# The JSI player (`jsi2`)

The `jsi2` flavour loads your Rust library through one native module the app
installs once, `@ubjs/react-native`. Your library ships no native code of its
own: TypeScript, a shared library per Android ABI, and a dynamic framework for
iOS. App developers need Xcode or the NDK, which every React Native app needs
already, and never a Rust toolchain.

## For app developers

```sh
npm install @ubjs/react-native
```

It must be a **direct** dependency of the app: React Native autolinking reads
only the app's own `package.json`. Then `pod install` or a Gradle sync. Every
library generated with `ubrn jsi2` declares it as a peer dependency and fails
loudly when it is missing: `pod install` cannot resolve the `UbjsReactNative`
pod, Gradle cannot find the `:ubjs_react-native` project, and if both are
bypassed the library throws at import.

### Versions

`@ubjs/react-native` supports React Native releases from the last 12 months:
**0.83 or later** as of this release, as its peer range says. Nothing tests
older releases or the old architecture.

Regenerate your bindings and upgrade `@ubjs/react-native` to the same release
together: bindings generated for this release against an older
`@ubjs/react-native` throw `IncompatiblePlayer` on the first async call.

### Where async work runs

Async functions run their Rust code on one native thread, `ubrn-player`, which
every library in the app shares. Sync calls still run on the JS thread, unless
you generate with `--async`; see
[below](#every-call-off-the-js-thread-asyncdelivery).

An async call settles after a hop to that thread and back. On Android that
costs about 0.2 ms: measured on a Pixel 9a with React Native 0.88, a call that
is ready at once takes 0.15 to 0.35 ms, and one woken from another thread 0.3
to 0.6 ms. Nearly all of that is waking threads, so slower cores pay about the
same. On an iPhone 15 the hop costs nothing measurable: the same calls take
15 µs and 21 µs, no slower than when they ran on the JS thread. If your app
makes hundreds of small async calls in a burst on Android, batch them.

When an async body calls back into JS, through a callback interface or a
foreign trait, the thread waits until JS has run the callback, and every other
async call waits with it. A library that minds can spawn the work onto its own
runtime.

There is no ordering between an async call's body and the calls you make after
starting it: the body may run at the same time as them.

Don't hold a Rust lock across a callback into JS if a sync call also takes that
lock. The body waits for JS, JS waits for the lock, and neither moves.

If one call holds the thread for 5 s, ubrn logs `ubrn-player: <call> has run
for 5 s with <M> tasks queued behind it…`, and once more at 30 s. The line goes
to logcat under the tag `ubrn` on Android, and to the unified log on iOS, where
Console.app shows it; search for `ubrn-player`. It ends by naming the section
of this guide to read: this one when nothing is queued behind the call, since
the wait is then most likely on the JS thread.

On a reload, async calls still in flight never settle, a body waiting on a
callback is released, and the thread goes on to serve the next runtime. Until
the next start registers the library again, the old runtime's callbacks return
empty values (`false`, `0`, `""`), and one that returns anything else, such as
an object, a record or a list, fails as a throwing callback does; after that, a
body still running from the old runtime can reach the new one. So an async body should reach its next
`await` promptly after a callback returns, and must not loop on callbacks.

For library authors: async bodies run on a thread that is not the JS thread,
and under `asyncDelivery` so does every call: sync exports, constructors,
`clone` and `free` included. State that code on the JS thread keeps in a
thread-local is not visible there, and on Android that thread is not attached
to the JVM.

### Every call off the JS thread: `asyncDelivery`

Pass `--async` to `ubrn build jsi2 <platform> --and-generate` or
`ubrn generate jsi2 all`, or set `asyncDelivery = true` in each crate's own
`uniffi.toml` (see [`asyncDelivery`](uniffi-toml.md#calling-the-player-asynchronously)).
Then await `uniffiInitAsync()` before your app's first call:

```ts
import { uniffiInitAsync } from "my-rust-lib";
await uniffiInitAsync();
```

A call made before `uniffiInitAsync()` throws.

Every call, `clone` and `free` included, then runs on the `ubrn-player`
thread, in the order you made it. Buffer allocation and string conversion stay
on the JS thread. Calls run in order, but Promises from different namespaces
may settle in either order. There is still no ordering between an async call's
body and the calls after it.

Every call now pays the hop an async call pays. With React Native 0.88, a
trivial sync call takes about 0.2 ms on a Pixel 9a, against about 0.01 ms under
`forceAsync`, and about 14 µs on an iPhone 15, against 4 µs.

Every crate of the library sets `asyncDelivery`, or none does. Generation
fails otherwise, and names the crates without it.

The rule below is for whoever passes `--async` and owns or wraps the Rust. App
code that calls the generated API cannot break it, because JS never blocks the
player thread. But an ordinary sequence of calls can trigger a library that
does.

One rule: nothing that runs on the player thread may block on a lock, a channel
or a future that an async call's body or a JS async callback must advance. Both
run on the player thread, so the wait deadlocks it, and a reload does not free
it. The [warning](#where-async-work-runs) ubrn logs after 5 s names this
section when tasks are queued behind the stuck call; if it never clears, this
rule is why. Make the export async and `await`, or spawn the work onto your own
runtime.

This is stricter than `forceAsync`. A foreign future's `complete`, which hands a
JS async callback's result to Rust, now waits its turn on the player thread
too. So these worked under `forceAsync` and now deadlock:

- any wait on the player thread whose release needs a JS async callback to
  finish, whether the waiter is a sync export or an async body:
  `block_on(listener.on_event())` in a body, or a body that blocks on a lock
  while another thread holds it across a JS async callback;
- a sync export that blocking-locks state that an async export holds across
  any `.await`. Say an async `update()` holds a `tokio::sync::Mutex` across a
  network call, and a sync `get()` calls `blocking_lock()` on it. An app that
  calls `update()` and then `get()` without awaiting hangs the player thread:
  `get()` waits for the lock, and `update()`'s next poll is queued behind
  `get()`.

What `asyncDelivery` does fix is a lock held only across a callback's start,
since JS is now free to start it. A sync export that blocks for long now
delays every async call, not only JS. Callbacks still block the player thread
until JS has started them.

An abort stops a call at its next `.await`, not before it starts: a call
aborted while it waits on a busy player thread still runs its body up to its
first `.await`.

On a reload, a call already running finishes and its result is dropped.
Exports, clones and frees still queued when the runtime is torn down do not
run, and the objects they would have freed leak with the old runtime. A JS
async callback's result that was already sent still reaches Rust. On Android
the runtime is torn down after React Native has destroyed it, so calls queued
just before a reload may still run; their results are dropped.

#### Moving from `forceAsync`

1. Replace `forceAsync = true` with `--async` on every command that generates
   (`ubrn build jsi2 <platform> --and-generate`, `ubrn generate jsi2 all`), or
   with `asyncDelivery = true` in every crate's `uniffi.toml`.
2. Await `uniffiInitAsync()` before your app's first call.
3. Regenerate, and upgrade `@ubjs/react-native` to this release with the
   regenerated bindings. An older `@ubjs/react-native` ignores `asyncDelivery`,
   so `uniffiInitAsync()` rejects with `IncompatiblePlayer`.

The generated API does not change. Then check five things:

- every method of a callback interface or foreign trait is `async fn` in Rust.
  `forceAsync = true` already needed this; a `forceAsync` list, or none, did
  not, and generation now fails and names the sync methods;
- nothing on the player thread waits for a JS async callback;
- no sync export `block_on`s, or blocking-locks, state that an async export
  holds across an `.await`;
- no async body blocks on a lock or channel that another thread holds across a
  JS async callback (under `forceAsync` this worked, because JS called
  `complete` itself);
- no sync export depends on running on the JS thread: thread-local state it
  shares with code that runs there, or JNI without attaching the thread.

## For library authors

The same toolchain as the `jsi` flavour: rustup, the iOS and Android targets,
and `cargo-ndk` (see [Before you start](../guides/rn/pre-installation.md)).
Your crate must build a `cdylib`:

```toml
[lib]
crate-type = ["lib", "cdylib"]
```

`ubrn` refuses to build a crate that does not.

### Configuration

A `jsi2:` section in `ubrn.config.yaml`; every key is optional.

```yaml
rust:
  directory: rust
  manifestPath: Cargo.toml
jsi2:
  # Where the TypeScript bindings go. Defaults to bindings.ts (src/generated).
  ts: src/generated
  # The Android ABIs the library ships. 64-bit only by default.
  androidTargets: [arm64-v8a, x86_64]
  # The iOS deployment target of the dylib and its framework.
  minIosVersion: "15.1"
  # Reverse-DNS prefix of the framework's bundle identifier. Defaults to the
  # Android package name.
  bundleIdPrefix: com.example
```

`android:` and `ios:` still supply the platform directories, the Android API
level, cargo extras and the iOS target list.

### Building and generating

```sh
ubrn build jsi2 android --and-generate            # lib<name>.so per ABI into android/src/main/jniLibs
ubrn build jsi2 ios --and-generate                # ios/<name>.xcframework of <name>.framework bundles
ubrn generate jsi2 all target/debug/lib<name>.dylib   # the TypeScript and packaging only
```

If `--async` is how your library gets `asyncDelivery`, pass it on every
rebuild: `ubrn build jsi2 ios --and-generate --async`. Without it,
`--and-generate` regenerates synchronous bindings.

`<name>` is your crate's cdylib name, what cargo puts in `lib<name>.dylib`.
Every module of the library opens the library by that name; the player maps
it to `lib<name>.so` on Android and the embedded `<name>.framework` on iOS.

`generate all` writes:

| file | |
| --- | --- |
| `src/index.tsx` | imports `@ubjs/react-native` first, guards its absence, re-exports and initialises each module (under `asyncDelivery`, `uniffiInitAsync()` initialises them) |
| `src/generated/*.ts` | the bindings |
| `<Name>.podspec` | vendors `ios/<name>.xcframework`, depends on `UbjsReactNative` |
| `android/build.gradle`, `android/src/main/AndroidManifest.xml` | package `jniLibs`; depend on `:ubjs_react-native` |
| `android/src/main/java/<pkg>/<Name>Package.java` | an empty `ReactPackage`: autolinking includes a library only if it has one |
| `package.json` | gains `peerDependencies["@ubjs/react-native"]` and `dependencies["@ubjs/core"]` when missing |

The library's `package.json` `files` field must include `ios/` (the
xcframework) and `android/src/main/jniLibs/` (the `.so` files), or the
published tarball carries the TypeScript and none of the binaries.
`create-react-native-library`'s scaffold lists both already.

## Release check on a device

The simulator never signs anything, so before a release run the library's app
on a physical iPhone once:

1. Build with `ubrn build jsi2 ios --and-generate` (device and simulator slices).
2. In the app's Xcode project, select a development team and a physical device, and run.
3. Confirm the framework was embedded and signed with the app's identity:

   ```sh
   APP=$(ls -d ~/Library/Developer/Xcode/DerivedData/*/Build/Products/Debug-iphoneos/*.app | head -1)
   codesign -dv --verbose=2 "$APP/Frameworks/<name>.framework"
   ```

   Expected: `Identifier=<bundle id>`, `Authority=Apple Development: ...`, and
   no `code object is not signed at all` error.
4. Call one function of the library and see its result on screen or in the console.
