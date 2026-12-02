/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
#pragma once

// runtimes/jsi/include/ubrn_jsi.h  (authoritative; mirrored by c_api.rs)
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

typedef struct UbrnJsiModule UbrnJsiModule;

typedef struct {
  const char* name;        // raw FFI symbol, e.g. "uniffi_arithmetical_fn_func_add"
  // Player tag names, length n_args, e.g. "UInt8" / "Callback". NUL-terminated,
  // valid for the ubrn_jsi_register call.
  const char* const* arg_tag_names;
  size_t n_args;
  // Parallel to arg_tag_names (length n_args): the type name for Callback,
  // Struct and Reference tags, NULL for scalars. The whole array may be NULL.
  const char* const* arg_type_names;
  const char* ret_tag_name;     // player tag name; scalar/RustBuffer only
  uint8_t has_rust_call_status; // 0 or 1
} UbrnFunctionSpec;

// One method signature of a callback interface that JS must implement.
typedef struct {
  const char* name;
  // Player tag names, length n_args. NUL-terminated, valid for the
  // ubrn_jsi_register call.
  const char* const* arg_tag_names;
  const char* const* arg_type_names;       // parallel to arg_tag_names; name for Callback/Struct/Reference tags, NULL for scalars (NULL whole-array allowed)
  size_t n_args;
  const char* ret_tag_name;                // player tag name; scalar/RustBuffer for direct
                                           // returns; for an out_return callback this MAY be
                                           // "Struct" (the struct is written through the
                                           // out_return pointer)
  uint8_t has_rust_call_status;            // 0 or 1
  uint8_t out_return;                      // 0 or 1
  // The return type's name for a "Struct" return, else NULL. Carries the
  // struct name so the callback's `ret` parses to Struct(name) (core ignores it
  // for out_return). Appended AFTER out_return; mirrored in c_api.rs.
  const char* ret_type_name;
} UbrnCallbackSpec;

// One field of a vtable struct.
typedef struct {
  const char* field_name;
  const char* type_tag_name;  // player tag name; typically "Callback"
  const char* type_name;      // callback name for Callback fields, else NULL
} UbrnStructField;

// A vtable struct definition (e.g. a callback interface's vtable layout).
typedef struct {
  const char* name;
  const UbrnStructField* fields;
  size_t n_fields;
} UbrnStructSpec;

// One async function: its start export, which the frontend calls through
// ubrn_jsi_call, and the four rust_future exports that finish it. Core adds
// the four to the function table itself; the start must already be there.
typedef struct {
  const char* start;        // the async function's own export
  const char* poll;
  const char* cancel;
  const char* complete;
  const char* free;
  const char* ret_tag_name; // complete's return tag, e.g. "UInt32", "RustBuffer", "Void"
} UbrnAsyncFunctionSpec;

typedef struct {
  const char* rustbuffer_alloc;
  const char* rustbuffer_free;
  const char* rustbuffer_from_bytes;
  const UbrnFunctionSpec* functions;
  size_t n_functions;
  const UbrnCallbackSpec* callbacks;
  size_t n_callbacks;
  const UbrnStructSpec* structs;
  size_t n_structs;
  const UbrnAsyncFunctionSpec* async_functions;  // NULL allowed when n_async_functions == 0
  size_t n_async_functions;
} UbrnModuleSpec;

// dlopen `lib_path`, resolve symbols, build CIFs. Returns NULL on error and writes
// a message into err_buf (NUL-terminated, truncated to err_len).
UbrnJsiModule* ubrn_jsi_register(const char* lib_path,
                                 const UbrnModuleSpec* spec,
                                 char* err_buf, size_t err_len);

// Invoke `fn_name`. `args[i]` points to `arg_sizes[i]` native-endian bytes for arg i
// (scalars, RustBuffer, callback fn-ptrs, and struct/vtable pointers). `status` is a
// *mut RustCallStatus (sizeof(RustCallStatus) bytes, caller-allocated) or NULL. The
// native return value is written into `out_ret` (out_ret_size bytes). Returns 0 on
// success, non-zero on engine error.
int ubrn_jsi_call(UbrnJsiModule* m, const char* fn_name,
                  const void* const* args, const size_t* arg_sizes, size_t n_args,
                  void* status, void* out_ret, size_t out_ret_size);

// RustBuffer mirror of core::RustBufferC. MUST match field order/sizes exactly:
// capacity (u64), len (u64), data (*mut u8).
typedef struct {
  uint64_t capacity;
  uint64_t len;
  uint8_t* data;
} UbrnRustBuffer;

UbrnRustBuffer ubrn_jsi_rustbuffer_alloc(UbrnJsiModule* m, uint64_t size);
UbrnRustBuffer ubrn_jsi_rustbuffer_from_bytes(UbrnJsiModule* m, const uint8_t* data, size_t len);
void ubrn_jsi_rustbuffer_free(UbrnJsiModule* m, UbrnRustBuffer buf);

void ubrn_jsi_free(UbrnJsiModule* m);

// Stop this module serving its frontend: set the unloading flag and invoke the
// abort hook registered at construction. Idempotent, and tolerates a NULL handle.
// Frees nothing, drains nothing and does not close the library — the module stays
// valid to call, but every trampoline it handed out now returns without calling
// into the frontend, zeroing whatever return bytes it has. An out_return callback
// has none, so Rust reads back FfiDefault::ffi_default() with call_status.code
// still 0. A callback that hands back a handle has no such default, and reports
// an unexpected error instead. No new trampoline or vtable can be built.
// Mirrors core::Module::disarm.
void ubrn_jsi_disarm(UbrnJsiModule* m);

// --- Callback support (Rust <-> JS) -----------------------------------------

typedef void (*UbrnOnJsThreadFn)(const uint8_t* args, uint8_t* ret, const void* user_data);
typedef void (*UbrnDispatchFn)(UbrnOnJsThreadFn on_js_thread, const uint8_t* args,
                               uint8_t* ret, const void* user_data);
typedef bool (*UbrnIsJsThreadFn)(const void* user_data);

// Create a libffi trampoline the loaded Rust library can invoke to call into JS.
// Returns NULL on error (unknown callback name / bad module).
const void* ubrn_jsi_make_trampoline(UbrnJsiModule* m, const char* callback_name,
                                     UbrnOnJsThreadFn on_js_thread, UbrnDispatchFn dispatch,
                                     UbrnIsJsThreadFn is_js_thread, const void* user_data);

// The trampoline already built for (callback_name, identity), or NULL if none.
// `identity` is a caller-minted number naming one JS function. Core owns the reuse map,
// the caller owns the naming, since JS identity is not something core can observe — so
// keeping identities distinct is the caller's job, and across every module it registers
// rather than one: a JS function reaching two modules carries one number into both.
// Also NULL on error (null module, null/not-UTF-8 name) — a miss and an error mean the
// same thing to a caller: build one.
// Mirrors core::Module::trampoline_for.
const void* ubrn_jsi_trampoline_for(UbrnJsiModule* m, const char* callback_name,
                                    uint64_t identity);

// Record fn_ptr as the trampoline for (callback_name, identity), so a later call with
// the same pair reuses it instead of building — and leaking — another. A null fn_ptr is
// recorded as-is; it would read back as a miss, costing reuse, not correctness.
// Mirrors core::Module::remember_trampoline.
void ubrn_jsi_remember_trampoline(UbrnJsiModule* m, const char* callback_name,
                                  uint64_t identity, const void* fn_ptr);

// Build a vtable byte blob from ordered (callback_name, fn_ptr) pairs. Returns NULL on error.
const void* ubrn_jsi_build_vtable(UbrnJsiModule* m, const char* struct_name,
                                  const char* const* callback_names,
                                  const void* const* fn_ptrs, size_t n);

// Invoke a fn pointer (e.g. a future completer) using the named callback's signature.
// arg_blob is the concatenation of each arg's repr(C) bytes; sizes[i] splits it. Returns 0 on success.
int ubrn_jsi_call_callback_ptr(UbrnJsiModule* m, const char* callback_name, const void* fn_ptr,
                               const uint8_t* arg_blob, const size_t* sizes, size_t n_args);

// Query the C struct layout (computed via libffi inside core) for a registered struct.
// Writes the total struct size to *out_total_size and, for up to `cap` fields, the
// per-field byte offset/size into out_offsets[i]/out_sizes[i]. Returns the struct's
// real field count (> cap means out_offsets/out_sizes were truncated; call again with
// a larger cap), or -1 on error (null module, unknown struct, null name).
// Mirrors core::Module::struct_field_offsets.
int ubrn_jsi_struct_field_offsets(UbrnJsiModule* m, const char* struct_name,
                                  size_t* out_total_size, size_t* out_offsets,
                                  size_t* out_sizes, size_t cap);

// Byte size and alignment of one flat argument slot for a player tag name.
// Either out-param may be NULL. Pure function of the tag name, resolved at
// registration. Returns false for a name with no slot geometry.
bool ubrn_jsi_scalar_slot_size_align(const char* tag_name, size_t* out_size, size_t* out_align);

// Byte width of a function's return value as ubrn_jsi_call writes it, for a
// player tag name: the slot geometry above, except that a pointer return is
// always 8 bytes. Size a function's out_ret from this, never from the slot
// geometry, which is pointer-width and so too small on a 32-bit host.
// out_size may be NULL. Returns false for a name with no return width
// (an unrecognized tag, or a Struct).
bool ubrn_jsi_return_size(const char* tag_name, size_t* out_size);

// Byte offsets and sizes of a callback's argument slots, in CIF order
// [declared args, out-return ptr?, RustCallStatus ptr?] — the layout core's
// trampoline packs. Writes the whole buffer's byte length to *out_total_size
// and, for up to `cap` slots, the per-slot offset/size into
// out_offsets[i]/out_sizes[i]. Returns the callback's real slot count (> cap
// means out_offsets/out_sizes were truncated; call again with a larger cap),
// or -1 on error (null module, unknown callback, null name).
// Mirrors core::Module::callback_arg_layout.
int ubrn_jsi_callback_arg_layout(UbrnJsiModule* m, const char* callback_name,
                                 size_t* out_total_size, size_t* out_offsets,
                                 size_t* out_sizes, size_t cap);

// --- Futures ------------------------------------------------------------------
//
// Core runs an async function's poll loop, and so its body, on core's
// `ubrn-player` thread: one per process, shared by every runtime and module.
// The shim starts each future, calling the start export with ubrn_jsi_call, and
// hands it to ubrn_jsi_future_drive with a host whose schedule is
// ubrn_jsi_player_thread_schedule: on the JS thread, or, for a module with
// `asyncDelivery`, in a task it posts to the player thread. The host hears back
// once through on_complete, on the player thread, where it copies the result
// out and pushes a lift onto a UbrnCompletionQueue. The queue calls drain_soon,
// on the player thread, only when it goes from empty to non-empty, so a burst
// of completions costs one JS task; the host then calls
// ubrn_jsi_completion_queue_drain on the JS thread, which lifts the results
// into JS.
//
// No callback the host hands core may throw: schedule, on_complete, drain_soon
// and each completion-queue task. Wrap each body in try { ... } catch (...) {}.

#define UBRN_FUTURE_COMPLETED 0
#define UBRN_FUTURE_ABANDONED 1

typedef void (*UbrnFutureTaskFn)(void* task_data);

// Run task(task_data) soon on the host's thread; for
// ubrn_jsi_player_thread_schedule, the player thread. Never inline, inside
// schedule: from another thread the task may start at once. Core calls this
// from any thread, including inside a poll, so it must not block. Run each task
// exactly once: a task never run leaves its call unsettled for good.
typedef void (*UbrnFutureScheduleFn)(UbrnFutureTaskFn task, void* task_data, const void* host_data);

// Reports a finished call, once, on the host's thread: the player thread for
// ubrn_jsi_player_thread_schedule. On UBRN_FUTURE_COMPLETED `ret` holds the
// complete export's return, 8-byte aligned, `ret_len` bytes, valid only during
// this call: copy it out. The host then owns any RustBuffer in `ret` and the
// status's error buffer.
// UBRN_FUTURE_ABANDONED means the module went away first; `ret_len` is then 0.
// `status` points at a RustCallStatus; NULL, like `ret`, when abandoned.
typedef void (*UbrnFutureCompleteFn)(void* call_data, uint8_t outcome, const void* status,
                                     const uint8_t* ret, size_t ret_len, const void* host_data);

// `schedule`, `on_complete` and whatever `host_data` reaches must stay valid for
// the life of the process: a wake from another thread that passed its checks just
// before ubrn_jsi_disarm can still call `schedule` after it returns. So leak this
// state, and reach anything a reload frees only through data it never frees.
//
// ubrn_jsi_disarm silences only the calls in flight when it runs: a call driven
// after it is still reported, as UBRN_FUTURE_ABANDONED, so on_complete must check
// the host's own abort flag before touching the runtime.
typedef struct {
  UbrnFutureScheduleFn schedule;
  UbrnFutureCompleteFn on_complete;
  const void* host_data;
} UbrnFutureHost;

// Run the poll loop for `rust_future`, already started by calling `start_fn`.
// Polls nothing before returning: the first poll is a task host.schedule runs.
// When the host's thread is not the caller's, as with the player thread,
// on_complete can run there before drive returns, so the bridge must not need
// call_data after drive unless its on_complete leaves it alive, as one that
// only queues a lift for the JS thread does. `host` is copied.
// The call id, never 0; 0 on error, with err_buf written (NUL-terminated,
// truncated to err_len): a NULL module, start_fn, host or hook, or a start_fn
// registered without an async function spec. On error nothing is scheduled and
// the started future is never polled or freed, so drive only what was
// registered as async.
uint64_t ubrn_jsi_future_drive(UbrnJsiModule* m, const char* start_fn, uint64_t rust_future,
                               const UbrnFutureHost* host, void* call_data,
                               char* err_buf, size_t err_len);

// Cancel a call this module is driving, by posting a cancel task through the
// call's own host; safe from any thread. Posted because the host's thread frees
// the future when the call finishes: a cancel made on another thread could
// reach a freed handle, while on the host's thread the check and the free cannot
// interleave. The loop runs on to complete, which reports the cancellation in
// its status. Does nothing for a NULL module or a call already reported.
void ubrn_jsi_future_cancel(UbrnJsiModule* m, uint64_t call_id);

// Calls driven and not yet settled, by a report or by disarm. 0 for NULL.
uint64_t ubrn_jsi_futures_in_flight(UbrnJsiModule* m);

// A UbrnFutureScheduleFn that queues the task at the back of the `ubrn-player`
// thread's FIFO, starting the thread on first use. It never blocks and never
// runs the task inline, though the player thread may start it before this
// returns. `host_data` is ignored: each task's own data says which host it
// belongs to.
void ubrn_jsi_player_thread_schedule(UbrnFutureTaskFn task, void* task_data, const void* host_data);

// Asks the host to call ubrn_jsi_completion_queue_drain soon on its JS thread.
// Called on the thread that pushed, the player thread for on_complete, so it
// must not block.
typedef void (*UbrnDrainSoonFn)(const void* user_data);

// A FIFO of (task, task_data) completions for one host's JS thread. Opaque, and
// never freed: a completion on the player thread may push after its runtime has
// gone.
typedef struct UbrnCompletionQueue UbrnCompletionQueue;

// A queue that calls drain_soon(user_data) when it goes from empty to non-empty.
// Until a drain empties it, later pushes do not ask again, so a host that drops
// a request never drains this queue again. NULL if drain_soon is NULL.
UbrnCompletionQueue* ubrn_jsi_completion_queue_new(UbrnDrainSoonFn drain_soon,
                                                   const void* user_data);

// Queue task(task_data) for the next drain, from any thread. A NULL q or task is
// a no-op.
void ubrn_jsi_completion_queue_push(UbrnCompletionQueue* q, UbrnFutureTaskFn task,
                                    void* task_data);

// Run, in order, every task queued when the drain began, on the JS thread. A
// task pushed meanwhile asks for a drain of its own. NULL is a no-op.
void ubrn_jsi_completion_queue_drain(UbrnCompletionQueue* q);

// --- Player thread watchdog --------------------------------------------------

// Names the task ubrn-player is running, for the line the watchdog logs when a
// task overruns. The label is copied, so it need be valid only during the call.
// NULL, or a call on any other thread, does nothing.
void ubrn_jsi_player_thread_label_task(const char* label);

// Receives one watchdog line, on the ubrn-watchdog thread. `line` is
// valid only during the call.
typedef void (*UbrnWatchdogSinkFn)(const char* line, const void* user_data);

// For tests only, and it changes the whole process: sets the watchdog's
// thresholds and sends each line to sink(line, user_data) as well as to the
// platform sink. A NULL sink leaves only the platform sink. `sink` and
// `user_data` must stay valid for the life of the process.
void ubrn_jsi_player_thread_watchdog_for_testing(uint64_t first_ms, uint64_t second_ms,
                                          UbrnWatchdogSinkFn sink, const void* user_data);

#ifdef __cplusplus
} // extern "C"
#endif
