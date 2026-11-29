#pragma once
#include <windows.h>
#include <d3d11_4.h>
#include <d3d12.h>
#include <dxgi1_5.h>
#include <wrl/client.h>
#include <array>
#include <cstdint>
#include <filesystem>
#include <memory>
#include <stdexcept>
#include <string>

using Microsoft::WRL::ComPtr;
namespace fs = std::filesystem;
void check(HRESULT result, const char *operation);
void fail(const char *operation, unsigned code);
struct Module {
    HMODULE handle{};
    explicit Module(const fs::path &path);
    ~Module() {
        if (handle)
            FreeLibrary(handle);
    }
    Module(const Module &) = delete;
    template <class T> T symbol(const char *name) {
        auto p = GetProcAddress(handle, name);
        if (!p)
            fail(name, GetLastError());
        return reinterpret_cast<T>(p);
    }
};
struct SharedTexture {
    ComPtr<ID3D12Resource> gpu;
    ComPtr<ID3D11Texture2D> video;
};
struct Bridge;
struct Provider {
    virtual ~Provider() = default;
    // Offscreen providers write their result to output. XeSS owns its swap chain.
    virtual void record(Bridge &, bool reset, float deltaMs) = 0;
    virtual int present(Bridge &, bool, bool) { return 0; }
};
struct Bridge {
    UINT width{}, height{}, outputWidth{}, outputHeight{};
    float upscaleSharpness{};
    HWND parent{};
    D3D12_BOX referenceBox{};
    fs::path directory, cache, neuralDirectory;
    ComPtr<ID3D11Device5> d11;
    ComPtr<ID3D11DeviceContext4> c11;
    ComPtr<ID3D12Device> device;
    ComPtr<ID3D12CommandQueue> queue;
    ComPtr<ID3D12CommandAllocator> allocator;
    ComPtr<ID3D12GraphicsCommandList> list;
    ComPtr<ID3D12Fence> fence;
    ComPtr<ID3D11Fence> otherFence;
    HANDLE event{};
    UINT64 ticket{};
    SharedTexture color, motion, depth, output;
    std::unique_ptr<Provider> provider;
    bool intel{}, neural{}, interpolate{}, commandsOpen{};
    void init(ID3D11Device *input, int engine);
    SharedTexture texture(DXGI_FORMAT format, D3D12_RESOURCE_FLAGS flags, UINT w = 0, UINT h = 0);
    void begin();
    void execute();
    void drain();
    void transition(ID3D12Resource *, D3D12_RESOURCE_STATES, D3D12_RESOURCE_STATES);
    int frame(ID3D11Texture2D *src, ID3D11Texture2D *mv, ID3D11Texture2D *dst, bool reset,
              float deltaMs, bool interpolate, bool vsync, ID3D11Texture2D *reference = nullptr,
              const unsigned *rect = nullptr);
    ~Bridge();
};
std::unique_ptr<Provider> makeNeural(Bridge &);
std::unique_ptr<Provider> makeFsr(Bridge &);
std::unique_ptr<Provider> makeUpscaler(Bridge &);
std::unique_ptr<Provider> makeDlss(Bridge &);
std::unique_ptr<Provider> makeIntel(Bridge &);
