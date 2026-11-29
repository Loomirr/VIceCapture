#include "bridge.h"
#include <cstdio>
#include <limits>

void fail(const char *operation, unsigned code) {
    char buf[240];
    std::snprintf(buf, sizeof(buf), "%s (0x%08X)", operation, code);
    throw std::runtime_error(buf);
}
void check(HRESULT hr, const char *what) {
    if (FAILED(hr))
        fail(what, hr);
}
Module::Module(const fs::path &path) {
    handle = LoadLibraryExW(path.c_str(), nullptr,
                            LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!handle)
        fail(path.filename().string().c_str(), GetLastError());
}
SharedTexture Bridge::texture(DXGI_FORMAT format, D3D12_RESOURCE_FLAGS flags, UINT w, UINT h) {
    D3D12_RESOURCE_DESC desc{};
    desc.Dimension = D3D12_RESOURCE_DIMENSION_TEXTURE2D;
    desc.Width = w ? w : width;
    desc.Height = h ? h : height;
    desc.DepthOrArraySize = desc.MipLevels = 1;
    desc.Format = format;
    desc.SampleDesc.Count = 1;
    desc.Flags = flags | D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET |
                 D3D12_RESOURCE_FLAG_ALLOW_SIMULTANEOUS_ACCESS;
    D3D12_HEAP_PROPERTIES heap{};
    heap.Type = D3D12_HEAP_TYPE_DEFAULT;
    heap.CreationNodeMask = heap.VisibleNodeMask = 1;
    SharedTexture tex;
    check(device->CreateCommittedResource(&heap, D3D12_HEAP_FLAG_SHARED, &desc,
                                          D3D12_RESOURCE_STATE_COMMON, nullptr,
                                          IID_PPV_ARGS(&tex.gpu)),
          "Create shared GPU texture");
    HANDLE shared{};
    check(device->CreateSharedHandle(tex.gpu.Get(), nullptr, GENERIC_ALL, nullptr, &shared),
          "Share texture");
    auto hr = d11->OpenSharedResource1(shared, IID_PPV_ARGS(&tex.video));
    CloseHandle(shared);
    if (FAILED(hr))
        fail(("Open shared texture format " + std::to_string(format)).c_str(), hr);
    return tex;
}
void Bridge::init(ID3D11Device *input, int engine) {
    check(input->QueryInterface(IID_PPV_ARGS(&d11)), "Direct3D 11.4 shared fences");
    ComPtr<ID3D11DeviceContext> immediate;
    d11->GetImmediateContext(&immediate);
    check(immediate.As(&c11), "Open D3D11 fence context");
    ComPtr<IDXGIDevice> dxgi;
    ComPtr<IDXGIAdapter> adapter;
    check(d11.As(&dxgi), "DXGI capture device");
    check(dxgi->GetAdapter(&adapter), "Get selected capture adapter");
    check(D3D12CreateDevice(adapter.Get(), D3D_FEATURE_LEVEL_12_0, IID_PPV_ARGS(&device)),
          "Create Direct3D 12 device on selected GPU");
    D3D12_COMMAND_QUEUE_DESC q{};
    check(device->CreateCommandQueue(&q, IID_PPV_ARGS(&queue)), "Create GPU queue");
    check(device->CreateCommandAllocator(q.Type, IID_PPV_ARGS(&allocator)),
          "Create command allocator");
    check(device->CreateCommandList(0, q.Type, allocator.Get(), nullptr, IID_PPV_ARGS(&list)),
          "Create command list");
    check(list->Close(), "Close command list");
    check(device->CreateFence(0, D3D12_FENCE_FLAG_SHARED, IID_PPV_ARGS(&fence)),
          "Create shared fence");
    HANDLE h{};
    check(device->CreateSharedHandle(fence.Get(), nullptr, GENERIC_ALL, nullptr, &h),
          "Share GPU fence");
    auto hr = d11->OpenSharedFence(h, IID_PPV_ARGS(&otherFence));
    CloseHandle(h);
    check(hr, "Open capture fence");
    event = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!event)
        fail("Create GPU completion event", GetLastError());
    color = texture(DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_NONE);
    motion = texture(DXGI_FORMAT_R16G16_FLOAT, D3D12_RESOURCE_FLAG_NONE);
    depth = texture(DXGI_FORMAT_R32_FLOAT, D3D12_RESOURCE_FLAG_ALLOW_RENDER_TARGET);
    output = texture(DXGI_FORMAT_R8G8B8A8_UNORM, D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
                     outputWidth, outputHeight);
    ComPtr<ID3D11RenderTargetView> rtv;
    check(d11->CreateRenderTargetView(depth.video.Get(), nullptr, &rtv),
          "Create neutral depth plane");
    const float plane[4] = {0.5f, 0, 0, 0};
    c11->ClearRenderTargetView(rtv.Get(), plane);
    begin();
    intel = engine == 3;
    neural = engine == 4;
    if (engine == 1)
        provider = makeDlss(*this);
    else if (engine == 2)
        provider = makeFsr(*this);
    else if (neural)
        provider = makeNeural(*this);
    else if (engine == 5)
        provider = makeUpscaler(*this);
    else if (intel)
        provider = makeIntel(*this);
    else
        throw std::runtime_error("Unknown experimental engine");
    execute();
}
void Bridge::drain() {
    const auto value = ++ticket;
    check(queue->Signal(fence.Get(), value), "Signal GPU completion");
    if (fence->GetCompletedValue() < value) {
        check(fence->SetEventOnCompletion(value, event), "Wait for GPU completion");
        if (WaitForSingleObject(event, 15000) != WAIT_OBJECT_0)
            throw std::runtime_error("GPU completion timed out");
    }
    check(device->GetDeviceRemovedReason(), "Graphics device");
}
void Bridge::begin() {
    check(allocator->Reset(), "Reset allocator");
    check(list->Reset(allocator.Get(), nullptr), "Reset command list");
    commandsOpen = true;
}
void Bridge::execute() {
    check(list->Close(), "Close dispatch list");
    commandsOpen = false;
    ID3D12CommandList *commands[] = {list.Get()};
    queue->ExecuteCommandLists(1, commands);
    drain();
}
void Bridge::transition(ID3D12Resource *res, D3D12_RESOURCE_STATES from, D3D12_RESOURCE_STATES to) {
    D3D12_RESOURCE_BARRIER b{};
    b.Type = D3D12_RESOURCE_BARRIER_TYPE_TRANSITION;
    b.Transition = {res, D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES, from, to};
    list->ResourceBarrier(1, &b);
}
int Bridge::frame(ID3D11Texture2D *src, ID3D11Texture2D *mv, ID3D11Texture2D *dst, bool reset,
                  float deltaMs, bool interpolate, bool vsync, ID3D11Texture2D *reference, const unsigned *rect) {
    referenceBox = {};
    if (reference) {
        if (!intel || !rect || rect[0] >= rect[2] || rect[1] >= rect[3] || rect[2] > width ||
            rect[3] > height)
            throw std::runtime_error("Invalid XeSS comparison region");
        referenceBox = {rect[0], rect[1], 0, rect[2], rect[3], 1};
        c11->CopyResource(output.video.Get(), reference);
    }
    c11->CopyResource(color.video.Get(), src);
    c11->CopyResource(motion.video.Get(), mv);
    auto value = ++ticket;
    check(c11->Signal(otherFence.Get(), value), "Signal capture uploads");
    c11->Flush();
    check(queue->Wait(fence.Get(), value), "Wait for capture inputs");
    begin();
    this->interpolate = interpolate;
    provider->record(*this, reset, deltaMs);
    execute();
    if (intel)
        return provider->present(*this, interpolate, vsync);
    if (!neural && !outputWidth && reset)
        return 0;
    c11->CopyResource(dst, output.video.Get());
    return 1;
}
Bridge::~Bridge() {
    if (commandsOpen && list)
        list->Close();
    if (queue && fence && event) {
        try {
            drain();
        } catch (...) {
        }
    }
    provider.reset();
    if (event)
        CloseHandle(event);
}
extern "C" __declspec(dllexport) Bridge *vice_create_v2(int engine, ID3D11Device *d11, HWND window,
                                                        unsigned w, unsigned h, const wchar_t *dir,
                                                        const wchar_t *cache,
                                                        const wchar_t *neuralDir, char *err,
                                                        unsigned cap) noexcept {
    try {
        auto b = std::make_unique<Bridge>();
        b->parent = window;
        b->width = w;
        b->height = h;
        b->directory = dir;
        b->cache = cache;
        if (neuralDir)
            b->neuralDirectory = neuralDir;
        b->init(d11, engine);
        return b.release();
    } catch (const std::exception &e) {
        std::snprintf(err, cap, "%s", e.what());
        return nullptr;
    }
}
extern "C" __declspec(dllexport) int vice_frame_v1(Bridge *b, ID3D11Texture2D *src,
                                                   ID3D11Texture2D *mv, ID3D11Texture2D *dst,
                                                   bool reset, float deltaMs, bool interpolate,
                                                   bool vsync, char *err, unsigned cap) noexcept {
    try {
        return b->frame(src, mv, dst, reset, deltaMs, interpolate, vsync);
    } catch (const std::exception &e) {
        std::snprintf(err, cap, "%s", e.what());
        return -1;
    }
}
extern "C" __declspec(dllexport) int vice_xess_compare_v1(Bridge *b, ID3D11Texture2D *color,
    ID3D11Texture2D *motion, ID3D11Texture2D *reference, const unsigned *rect,
    bool reset, float ms, bool interpolate, bool vsync, char *error, unsigned capacity) noexcept {
    try {
        return b->frame(color, motion, nullptr, reset, ms, interpolate, vsync, reference, rect);
    } catch (const std::exception &e) {
        std::snprintf(error, capacity, "%s", e.what());
        return -1;
    }
}
extern "C" __declspec(dllexport) Bridge *vice_create_upscale_v1(ID3D11Device *d11, UINT w, UINT h,
    UINT ow, UINT oh, const wchar_t *directory, char *error, UINT capacity) noexcept {
    try {
        auto b = std::make_unique<Bridge>();
        b->width = w;
        b->height = h;
        b->outputWidth = ow;
        b->outputHeight = oh;
        b->directory = directory;
        b->init(d11, 5);
        return b.release();
    } catch (const std::exception &e) {
        std::snprintf(error, capacity, "%s", e.what());
        return nullptr;
    }
}
extern "C" __declspec(dllexport) void vice_upscale_sharpness_v1(Bridge *b, float sharpness) noexcept {
    b->upscaleSharpness = sharpness;
}
extern "C" __declspec(dllexport) void vice_destroy_v1(Bridge *b) noexcept { delete b; }
