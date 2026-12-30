// Optional, module-ABI-specific access to V8 strings. Table lookup,
// UTF conversion and handling of exceptions stay in the Node-API library.
#include <node.h>
#include <node_buffer.h>
#ifdef ICONV_FAST_API
#include <v8-fast-api-calls.h>
#endif
#include <cstdlib>
#include <cstddef>
#include <cstdint>
#include <cstring>

extern "C" uint32_t iconv_write_utf16_v1(const uint16_t*, size_t, uint8_t*,
                                          size_t, uint32_t);
extern "C" uint32_t iconv_write_latin1_v1(const uint8_t*, size_t, uint8_t*,
                                           size_t, uint32_t);
extern "C" int32_t iconv_read_short_v1(const uint8_t*, size_t, uint16_t*,
                                        uint32_t);

#if defined(__aarch64__) && NODE_MAJOR_VERSION >= 24
extern "C" uint32_t iconv_write_new_v1(const uint16_t*, size_t, uint8_t*,
                                        size_t, uint32_t);
#endif

namespace {
using v8::ArrayBuffer;
using v8::FunctionCallbackInfo;
using v8::String;
using v8::Value;

constexpr size_t kShort = 192;
constexpr size_t kRead = 128;

// The caller checks the current bounds after copying the string. No JS
// runs while Rust writes into the private backing store. On Node 20
// checking for a resizable store would require sharing a C++ smart pointer
// across the V8 boundary, so use its current size synchronously.
bool Writable(v8::Local<ArrayBuffer> storage) {
#if NODE_MAJOR_VERSION >= 26
  if (storage->IsImmutable()) return false;
#endif
#if NODE_MAJOR_VERSION >= 22
  if (storage->IsResizableByUserJavaScript()) return false;
#endif
  return !storage->WasDetached();
}

struct ShortString {
  alignas(16) uint8_t latin[kShort];
  alignas(16) uint16_t wide[kShort + 16];
  size_t n;
  bool narrow;

  bool Copy(v8::Isolate* isolate, v8::Local<String> text) {
    n = text->Length();
    if (!n || n > kShort) return false;
    // A stack copy also protects against external string resources aliased
    // with the destination. Preserve the one-byte representation if possible.
    narrow = text->IsOneByte();
#if NODE_MAJOR_VERSION >= 24
    if (narrow)
      text->WriteOneByteV2(isolate, 0, n, latin);
    else
      text->WriteV2(isolate, 0, n, wide);
#else
    const int flags = String::NO_NULL_TERMINATION;
    const int length = static_cast<int>(n);
    const auto written = narrow
        ? text->WriteOneByte(isolate, latin, 0, length, flags)
        : text->Write(isolate, wide, 0, length, flags);
    if (written != length) return false;
#endif
    // Rust may read zeroes through the next complete vector.
    if (!narrow && n % 16) std::memset(wide + n, 0, 16 * sizeof(uint16_t));
    return true;
  }

  uint32_t Write(uint8_t* data, size_t size, uint32_t token) const {
    const size_t offset = token >> 8;
    if (offset < 8 || offset >= size) return UINT32_MAX;
    return narrow
        ? iconv_write_latin1_v1(latin, n, data + offset, size - offset, token & 255)
        : iconv_write_utf16_v1(wide, n, data + offset, size - offset, token & 255);
  }
};

template <bool Direct>
void WriteShort(const FunctionCallbackInfo<Value>& args) {
  if (!args[0]->IsString() || !args[1]->IsArrayBuffer()) return;
  ShortString text;
  if (!text.Copy(args.GetIsolate(), args[0].As<String>())) return;
  auto storage = args[1].As<ArrayBuffer>();
  const size_t size = storage->ByteLength();
  if (size < 8 || !Writable(storage)) return;
  auto* data = static_cast<uint8_t*>(storage->Data());
  if (!data) return;
  uint32_t token;
  if constexpr (Direct) {
    if (!args[2]->IsUint32()) return;
    token = args[2].As<v8::Uint32>()->Value();
  } else {
    std::memcpy(&token, data, sizeof(token));
    std::memset(data, 0, sizeof(token));
  }
  const uint32_t result = text.Write(data, size, token);
  if (result != UINT32_MAX) args.GetReturnValue().Set(result);
}

#if NODE_MAJOR_VERSION >= 24
void Write(const FunctionCallbackInfo<Value>& args) {
  if (!args[0]->IsString() || !args[1]->IsArrayBuffer() ||
      !args[2]->IsUint32())
    return;
  const auto text = args[0].As<String>();
  const size_t length = text->Length();
  if (length <= kShort) return;
  auto storage = args[1].As<ArrayBuffer>();
  if (!Writable(storage)) return;
  const uint32_t token = args[2].As<v8::Uint32>()->Value();
  const size_t offset = token >> 8;
  const size_t size = storage->ByteLength();
  if (offset >= size) return;
  auto* data = static_cast<uint8_t*>(storage->Data());
  if (!data) return;
  auto* dst = data + offset;
  const size_t capacity = size - offset;
  uint32_t result;
  {
    // End the view before making another V8 call or setting the result.
    String::ValueView view(args.GetIsolate(), text);
    if (view.is_one_byte()) return;
    const uint16_t* input = view.data16();
    const auto from = reinterpret_cast<uintptr_t>(input);
    const auto to = reinterpret_cast<uintptr_t>(dst);
    if (from <= to ? to - from < 2 * length : from - to < capacity) return;
    result = iconv_write_utf16_v1(input, length, dst, capacity, token & 255);
  }
  if (result != UINT32_MAX) args.GetReturnValue().Set(result);
}
#endif

void Read(const FunctionCallbackInfo<Value>& args) {
  if (!args[0]->IsUint8Array() || !args[1]->IsUint32()) return;
  auto view = args[0].As<v8::Uint8Array>();
  const size_t n = view->ByteLength();
  if (n < 16 || n > kRead) return;
  auto buffer = view->Buffer();
  if (buffer->IsSharedArrayBuffer() || buffer->WasDetached()) return;
#if NODE_MAJOR_VERSION >= 22
  if (buffer->IsResizableByUserJavaScript()) return;
  const auto* data = static_cast<const uint8_t*>(buffer->Data());
  if (!data) return;
  const auto* input = data + view->ByteOffset();
#else
  const size_t offset = view->ByteOffset();
  const size_t size = buffer->ByteLength();
  if (offset > size || n > size - offset) return;
  const auto* data = static_cast<const uint8_t*>(buffer->Data());
  if (!data) return;
  const auto* input = data + offset;
#endif
  const uint32_t id = args[1].As<v8::Uint32>()->Value();
  alignas(16) uint16_t units[kRead + 16];
  const int32_t count = iconv_read_short_v1(input, n, units, id);
  v8::MaybeLocal<String> text;
  const auto kind = v8::NewStringType::kNormal;
  if (count == -2)
    text = String::NewFromOneByte(args.GetIsolate(), input, kind, n);
  else if (count >= 0 && static_cast<size_t>(count) <= n)
    text = String::NewFromTwoByte(args.GetIsolate(), units, kind, count);
  v8::Local<String> result;
  if (text.ToLocal(&result)) args.GetReturnValue().Set(result);
}

#if defined(__aarch64__) && NODE_MAJOR_VERSION >= 24
// Hand a malloc allocation to Node, which takes ownership on both
// success and failure. Only bytes initialized by Rust become visible.
void Encode(const FunctionCallbackInfo<Value>& args) {
  if (!args[0]->IsString() || !args[1]->IsUint32()) return;
  const auto text = args[0].As<String>();
  const size_t n = text->Length();
  const auto id = args[1].As<v8::Uint32>()->Value();
  if (n <= kShort || n > UINT32_MAX / 4 || id > 8 || id == 1) return;
  const size_t maximum = n * (id == 8 ? 3 : 2);
  auto* data = static_cast<uint8_t*>(std::malloc(maximum));
  if (!data) return;
  auto* isolate = args.GetIsolate();
  uint32_t length;
  {
    String::ValueView view(isolate, text);
    length = view.is_one_byte() ? UINT32_MAX
        : iconv_write_new_v1(view.data16(), n, data, maximum, id);
  }
  if (!length || length > maximum) {
    std::free(data);
    return;
  }
  if (length < maximum) {
    auto* smaller = static_cast<uint8_t*>(std::realloc(data, length));
    if (smaller) data = smaller;
  }
  v8::Local<v8::Object> result;
  if (node::Buffer::New(isolate, reinterpret_cast<char*>(data), length)
          .ToLocal(&result))
    args.GetReturnValue().Set(result);
}
#endif
#ifdef ICONV_FAST_API
// A worker owns its current fixed-size slab. Pin only the backing store
// identity. Each call checks for detachment and obtains the current data
// pointer. Foreign or resizable buffers never take the shortcut.
#if NODE_MAJOR_VERSION >= 24
constexpr size_t kSlab = 32768;
struct Slab {
  v8::Global<ArrayBuffer> owner;
};

void FreeSlab(void* data) { delete static_cast<Slab*>(data); }

void SetSlab(const FunctionCallbackInfo<Value>& args) {
  if (!args[0]->IsArrayBuffer()) return;
  auto storage = args[0].As<ArrayBuffer>();
  if (storage->ByteLength() != kSlab || !Writable(storage)) return;
  auto* slab = static_cast<Slab*>(args.Data().As<v8::External>()->Value());
  slab->owner.Reset(args.GetIsolate(), storage);
  args.GetReturnValue().Set(true);
}

// WriteV2 copies code units without flattening ropes into a new JS
// string. The fast callback cannot allocate a JS object or execute JS.
uint32_t Fast(v8::Local<v8::Object>, v8::Local<Value> value,
              v8::Local<Value> dest, uint32_t token,
              v8::FastApiCallbackOptions& options) {
  if (!value->IsString()) return UINT32_MAX;
  auto* slab = static_cast<Slab*>(options.data.As<v8::External>()->Value());
  if (slab->owner.IsEmpty() || dest != slab->owner) return UINT32_MAX;
  auto storage = dest.As<ArrayBuffer>();
  if (storage->WasDetached()) return UINT32_MAX;
  auto* data = static_cast<uint8_t*>(storage->Data());
  ShortString text;
  if (!data || !text.Copy(options.isolate, value.As<String>())) return UINT32_MAX;
  return text.Write(data, kSlab, token);
}
#else
// Older V8 fast callbacks can borrow flat Latin-1 strings directly.
// V8 dispatches other string representations to the regular callback.
uint32_t Fast(v8::Local<v8::Object>, const v8::FastOneByteString& text,
              v8::Local<Value> dest, uint32_t token) {
  if (!dest->IsArrayBuffer() || !text.length || text.length > kShort)
    return UINT32_MAX;
  auto storage = dest.As<ArrayBuffer>();
  const size_t size = storage->ByteLength();
  const size_t offset = token >> 8;
  if (offset < 8 || offset >= size || !Writable(storage)) return UINT32_MAX;
  auto* data = static_cast<uint8_t*>(storage->Data());
  if (!data) return UINT32_MAX;
  const auto from = reinterpret_cast<uintptr_t>(text.data);
  const auto to = reinterpret_cast<uintptr_t>(data + offset);
  if (from <= to ? to - from < text.length : from - to < size - offset)
    return UINT32_MAX;
  return iconv_write_latin1_v1(reinterpret_cast<const uint8_t*>(text.data),
                              text.length, data + offset, size - offset, token & 255);
}
#endif
#endif
}  // namespace

NODE_MODULE_INIT() {
#if defined(__aarch64__) && NODE_MAJOR_VERSION >= 24
  NODE_SET_METHOD(exports, "encode", Encode);
#endif
  NODE_SET_METHOD(exports, "writeShort", WriteShort<false>);
#ifdef ICONV_FAST_API
  auto* isolate = v8::Isolate::GetCurrent();
  v8::Local<Value> data;
#if NODE_MAJOR_VERSION >= 24
  auto* slab = new Slab();
  node::AddEnvironmentCleanupHook(isolate, FreeSlab, slab);
  data = v8::External::New(isolate, slab);
  auto set = v8::Function::New(context, SetSlab, data, 1, v8::ConstructorBehavior::kThrow);
  exports->Set(context, String::NewFromUtf8Literal(isolate, "setSlab"),
               set.ToLocalChecked()).Check();
#endif
  static const auto fast = v8::CFunction::Make(Fast);
  auto fn = v8::FunctionTemplate::New(isolate, WriteShort<true>, data, {}, 3,
      v8::ConstructorBehavior::kThrow, v8::SideEffectType::kHasSideEffect, &fast);
  exports->Set(context, String::NewFromUtf8Literal(isolate, "writeFast"),
               fn->GetFunction(context).ToLocalChecked()).Check();
#endif
#if NODE_MAJOR_VERSION >= 24
  NODE_SET_METHOD(exports, "write", Write);
#endif
  NODE_SET_METHOD(exports, "read", Read);
}
