{%- let name = callback.name()|ffi_callback_name %}
{%- let return_type = callback.return_type() %}

// Callback function: {{ ns }}::{{ name }}
//
// We have the following constraints:
// - we need to pass a function pointer to Rust.
// - we need a jsi::Runtime and jsi::Function to call into JS.
// - function pointers can't store state, so we can't use a lamda.
//
// For this, we store a lambda as a global, as `rsLambda`. The `callback` function calls
// the lambda, which itself calls the `body` which then calls into JS.
//
// We then give the `callback` function pointer to Rust which will call the lambda sometime in the
// future.
namespace {{ ns }} {
    using namespace facebook;

    // Per-runtime callback slot: `callbackValue` is allocated and destroyed strictly on the
    // owning JS thread (`ensureSlot` / `cleanup` / `CallGuard`), never on a Tokio worker thread
    // and never across a reloaded runtime.
    struct CallbackSlot {
        jsi::Runtime *rt;
        std::shared_ptr<uniffi_runtime::UniffiCallInvoker> callInvoker;
        std::unique_ptr<jsi::Value> callbackValue;
        bool alive = true;
        size_t inFlightJsCalls = 0;

        ~CallbackSlot() {
            // Normal teardown resets `callbackValue` on the owning JS thread inside `cleanup()`
            // or `CallGuard`. If a slot outlives its runtime without JS-thread cleanup, avoid
            // running `~jsi::Value()` against a destroyed runtime from a non-JS thread.
            if (callbackValue) {
                (void)callbackValue.release();
            }
        }
    };

    {%- if name == "UniffiRustFutureContinuationCallback" %}
    struct PendingPoll {
        std::weak_ptr<CallbackSlot> slot;
        uint64_t jsData;
        uint64_t futureHandle;
    };
    {%- endif %}

    struct SlotRegistry {
        std::mutex mutex;
        std::shared_ptr<CallbackSlot> activeSlot;
        std::vector<std::shared_ptr<CallbackSlot>> slots;
        {%- if name == "UniffiRustFutureContinuationCallback" %}
        std::unordered_map<uint64_t, PendingPoll> pendingPolls;
        uint64_t nextPollId = 1;
        {%- endif %}
    };

    // Immortal registry: avoids static destruction order fiasco if a detached Rust thread
    // wakes during process shutdown.
    static SlotRegistry &registry() {
        static auto *reg = new SlotRegistry();
        return *reg;
    }

    // This is the main body of the callback. It's called from the JS thread
    // via `UniffiCallInvoker` after verifying the owning slot is still alive.
    static void body(jsi::Runtime &rt,
                     std::shared_ptr<uniffi_runtime::UniffiCallInvoker> callInvoker,
                     const jsi::Value &callbackValue
            {%- for arg in callback.arguments() %}
            {%-   let arg_t = arg.type_().borrow()|ffi_type_name %}
            {%-   let arg_nm_rs = arg.name()|var_name|fmt("rs_{}") %}
            , {{- arg_t }} {{ arg_nm_rs }}
            {%- endfor %}
            {%- if callback.has_rust_call_status_arg() -%}
            , RustCallStatus* uniffi_call_status
            {%- endif -%}
            {%- match return_type -%}
            {%- when Some(return_type) %}
            , {{ return_type|ffi_type_name }}* uniffi_direct_return
            {%- when None -%}
            {%- endmatch -%}) {

        {#- Rust hands each RustBuffer argument over to us, and `toJs` only gives JS a
            view of it. The JS side lifts (copies) every argument before the callback
            returns, so each buffer is freed when `body` exits, however it exits. The
            guards all come before the first `toJs`, so a throw from one conversion
            cannot skip the free of a later buffer. #}
        {%- for arg in callback.arguments_no_return() %}
        {%-   let arg_nm_rs = arg.name()|var_name|fmt("rs_{}") %}
        {%-   let arg_t = arg.type_().borrow()|ffi_type_name_from_js %}
        {%-   if arg_t == "RustBuffer" %}
        struct Free_{{ arg_nm_rs }} {
            RustBuffer buf;
            ~Free_{{ arg_nm_rs }}() { {{ arg.type_().borrow()|bridging_class(ci) }}::rustbuffer_free(buf); }
        } free_{{ arg_nm_rs }} { {{ arg_nm_rs }} };
        {%-   endif %}
        {%- endfor %}

        // Convert the arguments from Rust, into jsi::Values.
        // We'll use the Bridging class to do this…
        {%- for arg in callback.arguments_no_return() %}
        {%-   let arg_nm_rs = arg.name()|var_name|fmt("rs_{}") %}
        {%-   let arg_nm = arg.name()|var_name|fmt("js_{}") %}
        auto {{ arg_nm }} = {{ arg.type_().borrow()|bridging_class(ci) }}::toJs(rt, callInvoker, {{ arg_nm_rs }});
        {%- endfor %}

        // Now we are ready to call the callback.
        // We are already on the JS thread, because this `body` function was
        // invoked from the CallInvoker.
        try {
            // Getting the callback function
            auto cb = callbackValue.asObject(rt).asFunction(rt);
            auto uniffiResult = cb.call(rt
            {%- for arg in callback.arguments_no_return() %}
            {%-   let arg_nm = arg.name()|var_name|fmt("js_{}") -%}
                , {{ arg_nm }}
            {%- endfor %}
            );

            {% if callback.has_rust_call_status_arg() -%}
            // Now copy the result back from JS into the RustCallStatus object.
            {{ ci.cpp_namespace() }}::Bridging<RustCallStatus>::copyFromJs(rt, callInvoker, uniffiResult, uniffi_call_status);

            if (uniffi_call_status->code != UNIFFI_CALL_STATUS_OK) {
                // The JS callback finished abnormally, so we cannot retrieve the return value.
                return;
            }
            {%- endif %}

            {% match callback.arg_return_type() -%}
            {%- when Some with (arg_t) %}
            {%- let return_var = callback.arg_return_cpp_name() %}
            // return type is {{ arg_t|fmt("{:?}") }}
            {%- let is_async = arg_t.is_foreign_future() %}
            {%- let arg_t_label = arg_t|ffi_type_name_from_js %}
            // Finally, we need to copy the return value back into the Rust pointer.
            *{{ return_var }} =
                {{ arg_t|bridging_namespace(ci) }}::Bridging<
                {%- if is_async %}
                    {{ arg_t_label }}
                {%- else %}
                    ReferenceHolder<{{ arg_t_label }}>
                {%- endif %}
                >::fromJs(
                    rt, callInvoker, uniffiResult
                );
            {%- else %}
            {%- endmatch %}

            {%- match return_type -%}
            {%- when Some(return_type) %}
            // Write the direct return value back to the caller.
            if (uniffi_direct_return != nullptr) {
                *uniffi_direct_return = {{ return_type|bridging_class(ci) }}::fromJs(
                    rt, callInvoker, uniffiResult
                );
            }
            {%- when None -%}
            {%- endmatch %}
        } catch (const jsi::JSError &error) {
            std::cout << "Error in callback {{ name }}: "
                    << error.what() << std::endl;
            throw error;
        }
    }

    static {% match return_type %}{%- when Some(return_type) %}{{ return_type|ffi_type_name }}{%- when None %}void{%- endmatch %} callback(
            {%- for arg in callback.arguments() %}
            {%-   let arg_t = arg.type_().borrow()|ffi_type_name %}
            {%-   let arg_nm_rs = arg.name()|var_name|fmt("rs_{}") %}
            {{- arg_t }} {{ arg_nm_rs }}
            {%- if !loop.last %}, {% endif %}
            {%- endfor %}
            {%- if callback.has_rust_call_status_arg() -%}
            , RustCallStatus* uniffi_call_status
            {%- endif -%}) {
        // Keep `extern "C"` boundary exception-safe: no C++ exception may unwind into Rust.
        try {
            auto &reg = registry();
            std::shared_ptr<CallbackSlot> slot;
            {
                std::lock_guard<std::mutex> lock(reg.mutex);
                {%- if name == "UniffiRustFutureContinuationCallback" %}
                auto it = reg.pendingPolls.find(rs_data);
                if (it != reg.pendingPolls.end()) {
                    slot = it->second.slot.lock();
                    rs_data = it->second.jsData;
                    reg.pendingPolls.erase(it);
                }
                {%- else %}
                slot = reg.activeSlot;
                {%- endif %}
                if (slot && !slot->alive) {
                    slot.reset();
                }
            }
            if (!slot) {
                // Rust can still call after the runtime is gone or reloaded: drop safely.
                {#- Any RustBuffer arguments are still ours, so free them before returning. #}
                {%- for arg in callback.arguments_no_return() %}
                {%-   let arg_nm_rs = arg.name()|var_name|fmt("rs_{}") %}
                {%-   let arg_t = arg.type_().borrow()|ffi_type_name_from_js %}
                {%-   if arg_t == "RustBuffer" %}
                {{ arg.type_().borrow()|bridging_class(ci) }}::rustbuffer_free({{ arg_nm_rs }});
                {%-   endif %}
                {%- endfor %}
                {%- match return_type %}
                {%- when Some(_) %}
                return 0;
                {%- when None %}
                return;
                {%- endmatch %}
            }

            {%- match return_type -%}
            {%- when Some(return_type) %}
            {{ return_type|ffi_type_name }} uniffi_result = 0;
            {%- when None -%}
            {%- endmatch %}

            uniffi_runtime::UniffiCallFunc jsLambda = [
                slot
                {%- for arg in callback.arguments() %}
                {%-   let arg_nm_rs = arg.name()|var_name|fmt("rs_{}") %}
                , {{ arg_nm_rs }}
                {%- endfor %}
                {%- if callback.has_rust_call_status_arg() -%}
                , uniffi_call_status
                {%- endif -%}
                {%- if return_type.is_some() -%}
                , uniffi_direct_return = &uniffi_result
                {%- endif -%}
            ](jsi::Runtime &rt) mutable {
                auto &reg = registry();
                const jsi::Value *cbPtr = nullptr;
                {
                    std::lock_guard<std::mutex> lock(reg.mutex);
                    if (!slot->alive || !slot->callbackValue || slot->rt != &rt) {
                        {%- for arg in callback.arguments_no_return() %}
                        {%-   let arg_nm_rs = arg.name()|var_name|fmt("rs_{}") %}
                        {%-   let arg_t = arg.type_().borrow()|ffi_type_name_from_js %}
                        {%-   if arg_t == "RustBuffer" %}
                        {{ arg.type_().borrow()|bridging_class(ci) }}::rustbuffer_free({{ arg_nm_rs }});
                        {%-   endif %}
                        {%- endfor %}
                        return;
                    }
                    slot->inFlightJsCalls++;
                    cbPtr = slot->callbackValue.get();
                }

                // Keep `callbackValue` alive across `body()` even if `cleanup()` runs reentrantly
                // or from a finalizer thread; destroy deferred `callbackValue` here on the JS thread.
                struct CallGuard {
                    SlotRegistry &reg;
                    std::shared_ptr<CallbackSlot> slot;
                    ~CallGuard() noexcept {
                        std::unique_ptr<jsi::Value> doomed;
                        {
                            std::lock_guard<std::mutex> lock(reg.mutex);
                            slot->inFlightJsCalls--;
                            if (slot->inFlightJsCalls == 0 && !slot->alive && slot->callbackValue) {
                                doomed = std::move(slot->callbackValue);
                            }
                        }
                        doomed.reset();
                    }
                } callGuard{reg, slot};

                body(rt, slot->callInvoker, *cbPtr
                    {%- for arg in callback.arguments() %}
                    {%-   let arg_nm_rs = arg.name()|var_name|fmt("rs_{}") %}
                    , {{ arg_nm_rs }}
                    {%- endfor %}
                    {%- if callback.has_rust_call_status_arg() -%}
                    , uniffi_call_status
                    {%- endif -%}
                    {%- if return_type.is_some() -%}
                    , uniffi_direct_return
                    {%- endif -%}
                );
            };

            {% if callback.is_blocking() -%}
            slot->callInvoker->invokeBlocking(slot->rt, jsLambda);
            {%- else %}
            slot->callInvoker->invokeNonBlocking(std::move(jsLambda));
            {%- endif %}

            {%- if return_type.is_some() %}
            return uniffi_result;
            {%- endif %}
        } catch (...) {
            {%- match return_type %}
            {%- when Some(_) %}
            return 0;
            {%- when None %}
            return;
            {%- endmatch %}
        }
    }

    static std::shared_ptr<CallbackSlot> ensureSlot(
        jsi::Runtime &rt,
        std::shared_ptr<uniffi_runtime::UniffiCallInvoker> callInvoker,
        const jsi::Value &value
    ) {
        auto &reg = registry();
        auto *invokerKey = callInvoker.get();
        {
            std::lock_guard<std::mutex> lock(reg.mutex);
            for (auto &existing : reg.slots) {
                if (existing->callInvoker.get() == invokerKey &&
                    existing->alive &&
                    existing->callbackValue) {
                    reg.activeSlot = existing;
                    return existing;
                }
            }
        }

        // Perform all JSI allocations outside `reg.mutex` so Hermes GC finalizing an older
        // HostObject on this JS thread cannot re-enter `reg.mutex` and self-deadlock.
        auto callbackFunction = value.asObject(rt).asFunction(rt);
        auto cbValue = std::make_unique<jsi::Value>(rt, callbackFunction);

        std::shared_ptr<CallbackSlot> chosen;
        {
            std::lock_guard<std::mutex> lock(reg.mutex);
            for (auto &existing : reg.slots) {
                if (existing->callInvoker.get() == invokerKey &&
                    existing->alive &&
                    existing->callbackValue) {
                    reg.activeSlot = existing;
                    chosen = existing;
                    break;
                }
            }
            if (!chosen) {
                auto slot = std::make_shared<CallbackSlot>();
                slot->rt = &rt;
                slot->callInvoker = std::move(callInvoker);
                slot->callbackValue = std::move(cbValue);
                slot->alive = true;
                reg.slots.push_back(slot);
                reg.activeSlot = slot;
                chosen = std::move(slot);
            }
        }
        // Any unused `cbValue` (from a concurrent race) is destroyed here on the JS thread.
        cbValue.reset();
        return chosen;
    }

    [[maybe_unused]] static {{ name }}
    makeCallbackFunction( // {{ ns }}
                    jsi::Runtime &rt,
                     std::shared_ptr<uniffi_runtime::UniffiCallInvoker> callInvoker,
                     const jsi::Value &value) {
        (void)ensureSlot(rt, std::move(callInvoker), value);
        return callback;
    }

    {%- if name == "UniffiRustFutureContinuationCallback" %}
    [[maybe_unused]] static std::pair<{{ name }}, uint64_t>
    registerPoll(
        jsi::Runtime &rt,
        std::shared_ptr<uniffi_runtime::UniffiCallInvoker> callInvoker,
        const jsi::Value &value,
        uint64_t futureHandle,
        uint64_t jsData
    ) {
        auto slot = ensureSlot(rt, std::move(callInvoker), value);
        auto &reg = registry();
        uint64_t pollId = 0;
        {
            std::lock_guard<std::mutex> lock(reg.mutex);
            pollId = reg.nextPollId++;
            if (pollId == 0) {
                pollId = reg.nextPollId++;
            }
            reg.pendingPolls.emplace(pollId, PendingPoll{slot, jsData, futureHandle});
        }
        return {callback, pollId};
    }

    [[maybe_unused]] static void forgetFuture(uint64_t futureHandle) {
        auto &reg = registry();
        std::lock_guard<std::mutex> lock(reg.mutex);
        for (auto it = reg.pendingPolls.begin(); it != reg.pendingPolls.end(); ) {
            if (it->second.futureHandle == futureHandle || it->second.slot.expired()) {
                it = reg.pendingPolls.erase(it);
            } else {
                ++it;
            }
        }
    }
    {%- endif %}

    // Called from `~{{ module_name }}()`. Matches by unique `invoker` pointer (never raw
    // `Runtime*` alone) to prevent ABA if a reloaded runtime reuses the same memory address.
    static void cleanup(jsi::Runtime *rt, uniffi_runtime::UniffiCallInvoker *invoker = nullptr) {
        auto &reg = registry();
        std::unique_ptr<jsi::Value> doomed;
        bool onJsThread = false;
        {
            std::lock_guard<std::mutex> lock(reg.mutex);
            std::shared_ptr<CallbackSlot> removed;
            for (auto it = reg.slots.begin(); it != reg.slots.end(); ++it) {
                bool match = invoker != nullptr
                    ? ((*it)->callInvoker.get() == invoker)
                    : ((*it)->rt == rt);
                if (match) {
                    removed = std::move(*it);
                    reg.slots.erase(it);
                    break;
                }
            }
            if (!removed) {
                return;
            }
            removed->alive = false;
            if (reg.activeSlot == removed) {
                reg.activeSlot = reg.slots.empty() ? nullptr : reg.slots.back();
            }
            {%- if name == "UniffiRustFutureContinuationCallback" %}
            for (auto it = reg.pendingPolls.begin(); it != reg.pendingPolls.end(); ) {
                auto locked = it->second.slot.lock();
                if (!locked || locked == removed) {
                    it = reg.pendingPolls.erase(it);
                } else {
                    ++it;
                }
            }
            {%- endif %}
            onJsThread = removed->callInvoker && removed->callInvoker->isOnJsThread();
            if (removed->inFlightJsCalls == 0) {
                doomed = std::move(removed->callbackValue);
            }
        }
        if (doomed) {
            if (onJsThread) {
                doomed.reset();
            } else {
                // Never run `~jsi::Value()` on a non-JS GC/finalizer thread.
                (void)doomed.release();
            }
        }
    }
} // namespace {{ ns }}
