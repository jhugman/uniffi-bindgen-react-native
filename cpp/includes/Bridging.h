/*
 * This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at http://mozilla.org/MPL/2.0/
 */
#pragma once

#include <cstddef>
#include <cstdint>
#include <memory>

namespace uniffi_jsi {

// Declare the Bridging template
template <typename T> struct Bridging;

// Property name used to stash a Rust-side capacity hint on a Uint8Array
// view that aliases Rust-owned memory. Set by `Bridging<RustBuffer>::toJs`
// when `capacity != len`; read by the JSI `rustbufferFree` host function
// to free with the original allocation's capacity. Defining this once
// here avoids silent drift between the two sites.
constexpr const char *kUbrnRustCapacity = "__ubrnRustCapacity";

/* ArrayBuffer constructor expects MutableBuffer*/
class CMutableBuffer : public jsi::MutableBuffer {
public:
  CMutableBuffer(uint8_t *data, size_t len) : _data(data), len(len) {}
  size_t size() const override { return len; }
  uint8_t *data() override { return _data; }

private:
  uint8_t *_data;
  size_t len;
};

// Overwrite `len` bytes with zeros. The stores go through a volatile pointer
// so the compiler cannot drop them as dead, even when the memory is freed
// right after.
inline void secureZero(void *data, size_t len) {
  volatile uint8_t *p = static_cast<volatile uint8_t *>(data);
  for (size_t i = 0; i < len; ++i) {
    p[i] = 0;
  }
}

// A MutableBuffer that owns a native copy of some bytes. Unlike
// CMutableBuffer, it frees the copy when the jsi::ArrayBuffer holding it is
// garbage collected, and zeroes it first: these copies hold lowered strings
// and serialized errors, which are often secrets (recovery phrases, keys,
// passwords).
class COwnedMutableBuffer : public jsi::MutableBuffer {
public:
  explicit COwnedMutableBuffer(size_t len)
      : _data(new uint8_t[len]), len(len) {}
  COwnedMutableBuffer(const COwnedMutableBuffer &) = delete;
  COwnedMutableBuffer &operator=(const COwnedMutableBuffer &) = delete;
  ~COwnedMutableBuffer() override { secureZero(_data.get(), len); }
  size_t size() const override { return len; }
  uint8_t *data() override { return _data.get(); }

private:
  std::unique_ptr<uint8_t[]> _data;
  size_t len;
};

// Wrap an `ArrayBuffer` as a `Uint8Array` by invoking the JS-side
// `Uint8Array` constructor. Used wherever native code hands a buffer of
// bytes to JS — the wasm/napi runtimes expose `Uint8Array` directly, and
// JSI follows suit so converters can decode against a single shape. The
// constructor lookup is a fast Hermes dictionary read; caching is a
// possible follow-up if profiling shows it's worth the plumbing.
inline jsi::Object arraybufferToUint8Array(jsi::Runtime &rt,
                                           jsi::ArrayBuffer arrayBuffer) {
  auto u8ctor = rt.global().getPropertyAsFunction(rt, "Uint8Array");
  return u8ctor.callAsConstructor(rt, jsi::Value(rt, std::move(arrayBuffer)))
      .asObject(rt);
}

} // namespace uniffi_jsi
