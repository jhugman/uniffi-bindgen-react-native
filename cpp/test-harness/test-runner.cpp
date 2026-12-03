/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */

#include <chrono>
#include <cstdlib>
#include <fstream>
#include <functional>
#include <iostream>
#include <optional>
#include <sstream>
#include <string>
#include <thread>
#ifndef _WIN32
#include <dlfcn.h>
#include <unistd.h>
#else
#include <windows.h>
#endif

/// The JS library that implements the setTimeout and setImmediate.
static const char *s_jslib =
#include "timers.js.inc"
    ;

#include "MyCallInvoker.h"
#include <ReactCommon/CallInvoker.h>
#include <hermes/hermes.h>
#include <jsi/instrumentation.h>

/// Read the contents of a file into a string.
static std::optional<std::string> readFile(const char *path) {
  std::ifstream fileStream(path);
  std::stringstream stringStream;

  if (fileStream) {
    stringStream << fileStream.rdbuf();
    fileStream.close();
  } else {
    // Handle error - file opening failed
    std::cerr << path << ": error opening file" << std::endl;
    return std::nullopt;
  }

  return stringStream.str();
}

using Resolver = std::function<std::string(const std::string &)>;
typedef void (*RegisterNativesFN)(
    facebook::jsi::Runtime &rt,
    std::shared_ptr<facebook::react::CallInvoker> callInvoker);
typedef void (*RegisterPlayerFN)(
    facebook::jsi::Runtime &rt,
    std::shared_ptr<facebook::react::CallInvoker> callInvoker,
    Resolver resolver);

// A native library exports one of two entries: the player's three-argument
// `ubrnRegisterPlayer`, or v1's two-argument `registerNatives`.
struct NativeLib {
  RegisterNativesFN legacy = nullptr;
  RegisterPlayerFN player = nullptr;
};

#ifndef _WIN32
static NativeLib loadNativeLib(const char *libraryPath) {
  void *handle = dlopen(libraryPath, RTLD_LAZY);
  if (!handle) {
    std::cerr << "*** Cannot open library: " << dlerror() << '\n';
    return {};
  }
  NativeLib lib;
  dlerror();
  lib.player = (RegisterPlayerFN)dlsym(handle, "ubrnRegisterPlayer");
  if (!lib.player) {
    dlerror();
    lib.legacy = (RegisterNativesFN)dlsym(handle, "registerNatives");
  }
  if (!lib.player && !lib.legacy) {
    std::cerr << "Cannot load 'ubrnRegisterPlayer' or 'registerNatives': "
              << dlerror() << '\n';
    dlclose(handle);
    return {};
  }
  return lib;
}
#else
static NativeLib loadNativeLib(const char *libraryPath) {
  HMODULE hModule = LoadLibraryA(libraryPath);
  if (!hModule) {
    std::cerr << "Cannot open library: " << GetLastError() << '\n';
    return {};
  }
  NativeLib lib;
  lib.player = (RegisterPlayerFN)GetProcAddress(hModule, "ubrnRegisterPlayer");
  if (!lib.player) {
    lib.legacy = (RegisterNativesFN)GetProcAddress(hModule, "registerNatives");
  }
  if (!lib.player && !lib.legacy) {
    std::cerr << "Cannot load 'ubrnRegisterPlayer' or 'registerNatives': "
              << GetLastError() << '\n';
    FreeLibrary(hModule);
    return {};
  }
  return lib;
}
#endif

// $UBRN_JSI_LIB_DIR/lib<name>.<ext>: where the fixture harness puts cdylibs.
static Resolver makeResolver() {
  const char *dir = std::getenv("UBRN_JSI_LIB_DIR");
  std::string base = dir ? dir : ".";
  return [base](const std::string &name) {
#if defined(_WIN32)
    return base + "\\" + name + ".dll";
#elif defined(__APPLE__)
    return base + "/lib" + name + ".dylib";
#else
    return base + "/lib" + name + ".so";
#endif
  };
}

static std::shared_ptr<facebook::jsi::Runtime> createRuntime() {
  // Cap the GC heap well below Hermes' 3 GB default. A real RN host runs Hermes
  // with a bounded heap so the GC collects under memory pressure; with the
  // default 3 GB cap a tight *synchronous* loop (e.g. lifting a deep recursive
  // structure x100) lets transient garbage balloon for seconds before Hermes
  // collects — and the OS can SIGKILL the process first. The event-loop GC
  // can't help a sync loop (it never yields), so the bound has to live here.
  // 1 GB is ample headroom over any fixture's legitimate live set.
  auto gcConfig = ::hermes::vm::GCConfig::Builder()
                      .withMaxHeapSize(1u << 30) // 1 GB
                      .build();
  auto runtimeConfig = ::hermes::vm::RuntimeConfig::Builder()
                           .withIntl(false)
                           .withMicrotaskQueue(true)
                           .withGCConfig(gcConfig)
                           .build();
  return facebook::hermes::makeHermesRuntime(runtimeConfig);
}

static std::vector<NativeLib> loadNativeLibraries(int argc, char **argv) {
  std::vector<NativeLib> libs;
  for (int i = 2; i < argc; i++) {
    auto lib = loadNativeLib(argv[i]);
    if (!lib.player && !lib.legacy) {
      throw std::runtime_error("Failed to load native library");
    }
    libs.push_back(lib);
  }
  return libs;
}

static void
registerNativeLibraries(facebook::jsi::Runtime &rt,
                        std::shared_ptr<facebook::react::CallInvoker> invoker,
                        const std::vector<NativeLib> &libs) {
  auto resolver = makeResolver();
  for (const auto &lib : libs) {
    if (lib.player) {
      lib.player(rt, invoker, resolver);
    } else {
      lib.legacy(rt, invoker);
    }
  }
}

static double currentTimeMillis() {
  auto now = std::chrono::steady_clock::now();
  return (double)std::chrono::duration_cast<std::chrono::milliseconds>(
             now.time_since_epoch())
      .count();
}

static void installPerformanceNow(facebook::jsi::Runtime &runtime) {
  auto fn = facebook::jsi::Function::createFromHostFunction(
      runtime, facebook::jsi::PropNameID::forAscii(runtime, "__performanceNow"),
      0,
      [](facebook::jsi::Runtime &rt, const facebook::jsi::Value &,
         const facebook::jsi::Value *, size_t) -> facebook::jsi::Value {
        auto now = std::chrono::steady_clock::now().time_since_epoch();
        double ms = std::chrono::duration<double, std::milli>(now).count();
        return facebook::jsi::Value(ms);
      });
  runtime.global().setProperty(runtime, "__performanceNow", fn);
}

static void installHeapInfo(facebook::jsi::Runtime &runtime) {
  auto fn = facebook::jsi::Function::createFromHostFunction(
      runtime, facebook::jsi::PropNameID::forAscii(runtime, "__hermesHeapInfo"),
      0,
      [](facebook::jsi::Runtime &rt, const facebook::jsi::Value &,
         const facebook::jsi::Value *, size_t) -> facebook::jsi::Value {
        auto info =
            rt.instrumentation().getHeapInfo(/*includeExpensive=*/false);
        facebook::jsi::Object out(rt);
        for (const auto &kv : info) {
          out.setProperty(rt, kv.first.c_str(),
                          facebook::jsi::Value(static_cast<double>(kv.second)));
        }
        return facebook::jsi::Value(rt, out);
      });
  runtime.global().setProperty(runtime, "__hermesHeapInfo", fn);
}

static void installGc(facebook::jsi::Runtime &runtime) {
  auto fn = facebook::jsi::Function::createFromHostFunction(
      runtime, facebook::jsi::PropNameID::forAscii(runtime, "__hermesGc"), 0,
      [](facebook::jsi::Runtime &rt, const facebook::jsi::Value &,
         const facebook::jsi::Value *, size_t) -> facebook::jsi::Value {
        rt.instrumentation().collectGarbage("test-runner");
        return facebook::jsi::Value::undefined();
      });
  runtime.global().setProperty(runtime, "__hermesGc", fn);
}

// Set by `__tearDownOffThread()`; main clears it before each iteration.
static bool s_tearDownOffThread = false;

// `__tearDownOffThread()`: destroy this iteration's runtime on another thread
// once its event loop ends. React Native on Android does that: it joins the JS
// thread, then destroys the runtime on a background thread, so the runtime's
// host objects die off the JS thread with nothing left draining its invoker.
static void installTearDownOffThread(facebook::jsi::Runtime &runtime) {
  auto fn = facebook::jsi::Function::createFromHostFunction(
      runtime,
      facebook::jsi::PropNameID::forAscii(runtime, "__tearDownOffThread"), 0,
      [](facebook::jsi::Runtime &, const facebook::jsi::Value &,
         const facebook::jsi::Value *, size_t) -> facebook::jsi::Value {
        s_tearDownOffThread = true;
        return facebook::jsi::Value::undefined();
      });
  runtime.global().setProperty(runtime, "__tearDownOffThread", fn);
}

// `__invokeAsyncCount()`: how many tasks this runtime's invoker has been
// posted, so a test can check that work is batched.
static void installInvokeAsyncCount(
    facebook::jsi::Runtime &runtime,
    std::shared_ptr<uniffi::testing::MyCallInvoker> invoker) {
  // Weak: the runtime's global must not keep the invoker alive.
  std::weak_ptr<uniffi::testing::MyCallInvoker> weak = invoker;
  auto fn = facebook::jsi::Function::createFromHostFunction(
      runtime,
      facebook::jsi::PropNameID::forAscii(runtime, "__invokeAsyncCount"), 0,
      [weak](facebook::jsi::Runtime &, const facebook::jsi::Value &,
             const facebook::jsi::Value *, size_t) -> facebook::jsi::Value {
        auto invoker = weak.lock();
        return facebook::jsi::Value(
            invoker ? static_cast<double>(invoker->postCount()) : 0.0);
      });
  runtime.global().setProperty(runtime, "__invokeAsyncCount", fn);
}

static int runEventLoop(facebook::jsi::Runtime &runtime,
                        std::shared_ptr<uniffi::testing::MyCallInvoker> invoker,
                        const std::string &jsCode, const char *jsPath) {
  try {
    installPerformanceNow(runtime);
    installHeapInfo(runtime);
    installGc(runtime);
    installTearDownOffThread(runtime);
    installInvokeAsyncCount(runtime, invoker);
    facebook::jsi::Object helpers =
        runtime
            .evaluateJavaScript(
                std::make_unique<facebook::jsi::StringBuffer>(s_jslib),
                "timers.js.inc")
            .asObject(runtime);
    auto peekMacroTask = helpers.getPropertyAsFunction(runtime, "peek");
    auto runMacroTask = helpers.getPropertyAsFunction(runtime, "run");

    runMacroTask.call(runtime, currentTimeMillis());

    runtime.evaluateJavaScript(
        std::make_unique<facebook::jsi::StringBuffer>(jsCode), jsPath);
    invoker->drainTasks(runtime);
    runtime.drainMicrotasks();

    double nextTimeMs;
    // As the React Native *host* stand-in, the test-runner owns GC scheduling.
    // A real RN Hermes collects during async work (idle callbacks / heap
    // pressure); this bare event loop does not, so transient per-await garbage
    // (promises, closures, handle-map churn) accumulates unbounded inside a
    // tight `for (await ...)` loop — allocation cost then grows linearly until
    // nothing ever collects it. Collect when the live heap has grown past a
    // threshold since the last collection: cheap when async is idle, and only
    // fires under real allocation pressure — a proxy for production GC
    // behaviour.
    auto allocatedBytes = [&runtime]() -> int64_t {
      const auto info =
          runtime.instrumentation().getHeapInfo(/*includeExpensive=*/false);
      const auto it = info.find("hermes_allocatedBytes");
      return it != info.end() ? it->second : 0;
    };
    constexpr int64_t kGcGrowthThreshold = 4 * 1024 * 1024; // 4 MB
    int64_t lastGcBytes = allocatedBytes();
    uint64_t loopCount = 0;
    while ((nextTimeMs = peekMacroTask.call(runtime).getNumber()) >= 0) {
      double duration = nextTimeMs - currentTimeMillis();
      if (duration > 0) {
        invoker->waitForTaskOrTimeout(duration);
      }
      invoker->drainTasks(runtime);
      runtime.drainMicrotasks();
      runMacroTask.call(runtime, currentTimeMillis());
      runtime.drainMicrotasks();
      // Check growth periodically (getHeapInfo is cheap but not free).
      if ((++loopCount & 0x3F) == 0 &&
          allocatedBytes() - lastGcBytes > kGcGrowthThreshold) {
        runtime.instrumentation().collectGarbage("test-runner: heap growth");
        lastGcBytes = allocatedBytes();
      }
    }
    return 0;
  } catch (facebook::jsi::JSError &e) {
    std::cerr << "JS Exception: " << e.getStack() << std::endl;
    return 1;
  }
}

// Exit if our parent process dies. The test-runner is spawned by the Rust test
// harness and can run for many minutes (e.g. the benchmark fixture). If the
// harness is interrupted (Ctrl-C, SIGKILL, an IDE stopping the run), the child
// is reparented to init/launchd and keeps grinding at ~100% CPU as an orphan —
// repeated interrupted runs then pile up CPU-pegged orphans that starve later
// runs. A background watchdog polls getppid(): once it changes, the original
// launcher is gone, so we _Exit immediately. This runs on its own thread, so it
// fires even while the JS thread is blocked in a long synchronous evaluate.
static void startParentDeathWatchdog() {
#ifndef _WIN32
  const pid_t initialParent = getppid();
  std::thread([initialParent]() {
    for (;;) {
      std::this_thread::sleep_for(std::chrono::milliseconds(250));
      if (getppid() != initialParent) {
        // Orphaned: skip all teardown (another thread may be mid-Hermes) and
        // go.
        std::_Exit(2);
      }
    }
  }).detach();
#endif
}

// Each iteration evaluates the bundle in a fresh runtime; the second proves a
// fixture survives a reload. UBRN_TEST_RUNNER_ITERATIONS=1 is for a script
// that must run exactly once (a conformance rung prints one summary).
static int iterationCount() {
  const char *n = std::getenv("UBRN_TEST_RUNNER_ITERATIONS");
  return n && std::string(n) == "1" ? 1 : 2;
}

int main(int argc, char **argv) {
  startParentDeathWatchdog();

  // If no argument is provided, print usage and exit.
  if (argc < 2) {
    std::cout << "Usage: " << argv[0] << " <path-to-js-file> [<shared-lib>...]"
              << std::endl;
    return 1;
  }
  const char *jsPath = argv[1];

  // Read the file.
  auto optCode = readFile(jsPath);
  if (!optCode)
    return 1;

  try {
    auto nativeLibs = loadNativeLibraries(argc, argv);

    const int iterations = iterationCount();
    for (int i = 0; i < iterations; i++) {
      std::cout << "Running iteration " << (i + 1) << std::endl;

      s_tearDownOffThread = false;
      auto runtime = createRuntime();
      auto invoker = std::make_shared<uniffi::testing::MyCallInvoker>(*runtime);

      invoker->invokeAsync([i](facebook::jsi::Runtime &rt) {
        std::cout << "-- Starting the hermes event loop (iteration " << (i + 1)
                  << ")" << std::endl;
      });

      registerNativeLibraries(*runtime, invoker, nativeLibs);

      int status = runEventLoop(*runtime, invoker, *optCode, jsPath);
      if (status != 0)
        return status;

      if (s_tearDownOffThread) {
        std::thread([rt = std::move(runtime)]() mutable { rt.reset(); }).join();
      }
      // Otherwise the runtime is destroyed here, on this thread, when its
      // shared_ptr goes out of scope.
    }

    return 0;
  } catch (facebook::jsi::JSIException &e) {
    std::cerr << "JSI Exception: " << e.what() << std::endl;
    return 1;
  }
}
