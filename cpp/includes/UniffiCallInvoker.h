/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
#pragma once
#include <ReactCommon/CallInvoker.h>
#include <atomic>
#include <condition_variable>
#include <future>
#include <jsi/jsi.h>
#include <memory>
#include <mutex>
#include <thread>

namespace uniffi_runtime {
namespace jsi = facebook::jsi;
namespace react = facebook::react;
using UniffiCallFunc = std::function<void(jsi::Runtime &)>;

/**
 * A wrapper class to invoke a callback function on the JS thread.
 *
 * The is intended to have two methods:
 *
 * 1. `invokeBlocking`, which will wait until the JS thread is available,
 *    call the callback function, and then return.
 * 2. `invokeNonBlocking`, which will schedule the callback function to be
 * called when the JS thread is available, but not wait for it to complete.
 *
 * Conceptually, the `invokeNonBlocking` method should be more useful than it
 * actually is, however: the generated C++ cannot easily tell if the callback
 * function is synchronous or not.
 *
 * Other optimizations might also be available to use the `invokeNonBlocking`
 * method (e.g. `void` returns), were it not for the error cases.
 *
 * Until we can tell if the callback is async, we always use `invokeBlocking`,
 * and leave `invokeNonBlocking` unimplemented.
 */
class UniffiCallInvoker {
private:
  std::shared_ptr<react::CallInvoker> callInvoker_;
  std::thread::id threadId_;

public:
  UniffiCallInvoker(std::shared_ptr<react::CallInvoker> callInvoker)
      : callInvoker_(callInvoker), threadId_(std::this_thread::get_id()) {}

  bool isOnJsThread() const noexcept {
    return std::this_thread::get_id() == threadId_;
  }

  /**
   * Invokes the given function on the JS thread.
   *
   * If called from the JS thread, then the callback func is invoked
   * immediately using `rt` (which must be non-null on the JS thread).
   *
   * Otherwise, the callback is invoked on the JS thread via CallInvoker (never
   * dereferencing `rt` on the caller thread), and this thread blocks until it
   * completes or the invoker discards the task during teardown.
   */
  void invokeBlocking(jsi::Runtime *rt, UniffiCallFunc &func) {
    if (std::this_thread::get_id() == threadId_) {
      if (rt != nullptr) {
        func(*rt);
      }
    } else {
      struct PromiseGuard {
        std::shared_ptr<std::promise<void>> promise;
        std::atomic_flag settled = ATOMIC_FLAG_INIT;
        explicit PromiseGuard(std::shared_ptr<std::promise<void>> p)
            : promise(std::move(p)) {}
        PromiseGuard(const PromiseGuard &) = delete;
        PromiseGuard &operator=(const PromiseGuard &) = delete;
        void settle() noexcept {
          if (!settled.test_and_set(std::memory_order_acq_rel) && promise) {
            try {
              promise->set_value();
            } catch (...) {
            }
          }
        }
        ~PromiseGuard() noexcept { settle(); }
      };
      auto promise = std::make_shared<std::promise<void>>();
      auto future = promise->get_future();
      auto guard = std::make_shared<PromiseGuard>(promise);
      auto copiedFunc = func;
      react::CallFunc wrapper = [copiedFunc = std::move(copiedFunc),
                                 guard = std::move(guard)](jsi::Runtime &jsRt) mutable {
        try {
          copiedFunc(jsRt);
        } catch (...) {
          guard->settle();
          throw;
        }
        guard->settle();
      };
      callInvoker_->invokeAsync(std::move(wrapper));
      future.wait();
    }
  }

  void invokeBlocking(jsi::Runtime &rt, UniffiCallFunc &func) {
    invokeBlocking(&rt, func);
  }

  /**
   * Invokes the given function on the JS thread, by adding to
   * the event queue without dereferencing a caller-side runtime pointer.
   */
  void invokeNonBlocking(UniffiCallFunc func) {
    react::CallFunc wrapper = [func = std::move(func)](jsi::Runtime &rt) mutable {
      func(rt);
    };
    callInvoker_->invokeAsync(std::move(wrapper));
  }

  void invokeNonBlocking(jsi::Runtime &, UniffiCallFunc func) {
    invokeNonBlocking(std::move(func));
  }
};
} // namespace uniffi_runtime
