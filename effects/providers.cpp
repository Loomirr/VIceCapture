#include "bridge.h"
#include <api/include/dx12/ffx_api_dx12.h>
#include <api/include/ffx_api_loader.h>
#include <framegeneration/include/ffx_framegeneration.h>
#include <upscalers/include/ffx_upscale.h>
#if VICE_WITH_NGX
#include <nvsdk_ngx_helpers_dlssg_d3d.h>
#include <DirectXMath.h>
#endif
#include <vector>
#include <cstring>

namespace {
void ffxCheck(ffxReturnCode_t r, const char *what) {
    if (r != 0)
        fail(what, r);
}
uint64_t selectFsrVersion(ffxFunctions &api, ID3D12Device *device, uint64_t type, const char *requested) {
    ffxQueryDescGetVersions q{};
    q.header.type = FFX_API_QUERY_DESC_TYPE_GET_VERSIONS;
    q.createDescType = type;
    q.device = device;
    uint64_t count{};
    q.outputCount = &count;
    ffxCheck(api.Query(nullptr, &q.header), "Enumerate FidelityFX providers");
    if (!count || count > 256)
        throw std::runtime_error("No compatible FidelityFX provider on the selected adapter");
    std::vector<uint64_t> ids(count);
    std::vector<const char *> names(count);
    q.versionIds = ids.data();
    q.versionNames = names.data();
    ffxCheck(api.Query(nullptr, &q.header), "Read FidelityFX provider versions");
    std::string available;
    for (size_t i = 0; i < count; ++i) {
        if (!names[i])
            continue;
        if (std::strstr(names[i], requested))
            return ids[i];
        available += std::string(" ") + names[i];
    }
    throw std::runtime_error(std::string("FSR ") + requested + " unavailable. Providers:" + available);
}
struct Upscaler final : Provider {
    Module loader;
    ffxFunctions api{};
    ffxContext context{};
    explicit Upscaler(Bridge &b) : loader(b.directory / L"amd_fidelityfx_loader_dx12.dll") {
        ffxLoadFunctions(&api, loader.handle);
        if (!api.CreateContext || !api.Query || !api.DestroyContext || !api.Dispatch)
            throw std::runtime_error("Incomplete FidelityFX upscaling runtime");
        ffxCreateBackendDX12Desc backend{};
        backend.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12;
        backend.device = b.device.Get();
        ffxOverrideVersion version{};
        version.header.type = FFX_API_DESC_TYPE_OVERRIDE_VERSION;
        version.header.pNext = &backend.header;
        version.versionId = selectFsrVersion(api, b.device.Get(), FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE, "3.1.6");
        ffxCreateContextDescUpscale create{};
        create.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_UPSCALE;
        create.header.pNext = &version.header;
        create.maxRenderSize = {b.width, b.height};
        create.maxUpscaleSize = {b.outputWidth, b.outputHeight};
        create.flags = FFX_UPSCALE_ENABLE_AUTO_EXPOSURE | FFX_UPSCALE_ENABLE_NON_LINEAR_COLORSPACE;
        ffxCheck(api.CreateContext(&context, &create.header, nullptr), "Create FSR 3.1.6 upscaling context");
        ffxQueryGetProviderVersion active{};
        active.header.type = FFX_API_QUERY_DESC_TYPE_GET_PROVIDER_VERSION;
        if (api.Query(&context, &active.header) != 0 || active.versionId != version.versionId) {
            api.DestroyContext(&context, nullptr);
            throw std::runtime_error("Cannot verify the active FSR 3.1.6 upscaling provider");
        }
    }
    ~Upscaler() override { if (context) api.DestroyContext(&context, nullptr); }
    void record(Bridge &b, bool reset, float ms) override {
        ffxDispatchDescUpscale p{};
        p.header.type = FFX_API_DISPATCH_DESC_TYPE_UPSCALE;
        p.commandList = b.list.Get();
        p.color = ffxApiGetResourceDX12(b.color.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        p.depth = ffxApiGetResourceDX12(b.depth.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        p.motionVectors = ffxApiGetResourceDX12(b.motion.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        p.output = ffxApiGetResourceDX12(b.output.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        p.renderSize = {b.width, b.height};
        p.upscaleSize = {b.outputWidth, b.outputHeight};
        p.motionVectorScale = {1, 1};
        p.reset = reset;
        p.frameTimeDelta = ms;
        p.preExposure = 1;
        p.viewSpaceToMetersFactor = 1;
        p.cameraNear = 0.1f;
        p.cameraFar = 1000;
        p.cameraFovAngleVertical = 1.0472f;
        p.flags = FFX_UPSCALE_FLAG_NON_LINEAR_COLOR_SRGB;
        p.sharpness = b.upscaleSharpness;
        p.enableSharpening = p.sharpness > 0;
        ffxCheck(api.Dispatch(&context, &p.header), "Dispatch FSR 3.1.6 temporal upscaling");
    }
};
struct Fsr final : Provider {
    Module loader;
    ffxFunctions api{};
    ffxContext context{};
    ffxCreateBackendDX12Desc backend{};
    ffxCreateContextDescFrameGeneration create{};
    ffxOverrideVersion version{};
    uint64_t frameId{};
    explicit Fsr(Bridge &b) : loader(b.directory / L"amd_fidelityfx_loader_dx12.dll") {
        ffxLoadFunctions(&api, loader.handle);
        if (!api.CreateContext || !api.DestroyContext || !api.Query || !api.Configure ||
            !api.Dispatch)
            throw std::runtime_error("Incomplete FidelityFX SDK runtime");
        backend.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_BACKEND_DX12;
        backend.device = b.device.Get();
        create.header.type = FFX_API_CREATE_CONTEXT_DESC_TYPE_FRAMEGENERATION;
        create.displaySize = create.maxRenderSize = {b.width, b.height};
        create.backBufferFormat = FFX_API_SURFACE_FORMAT_R8G8B8A8_UNORM;
        create.flags = FFX_FRAMEGENERATION_ENABLE_DISPLAY_RESOLUTION_MOTION_VECTORS;
        version.versionId = selectFsrVersion(api, b.device.Get(), create.header.type, "3.1");
        version.header.type = FFX_API_DESC_TYPE_OVERRIDE_VERSION;
        version.header.pNext = &backend.header;
        create.header.pNext = &version.header;
        ffxCheck(api.CreateContext(&context, &create.header, nullptr), "Create FSR 3.1 FG");
    }
    ~Fsr() override {
        if (context)
            api.DestroyContext(&context, nullptr);
    }
    void record(Bridge &b, bool reset, float ms) override {
        ++frameId;
        ffxConfigureDescFrameGeneration cfg{};
        cfg.header.type = FFX_API_CONFIGURE_DESC_TYPE_FRAMEGENERATION;
        cfg.frameGenerationEnabled = true;
        cfg.flags = FFX_FRAMEGENERATION_FLAG_NO_SWAPCHAIN_CONTEXT_NOTIFY;
        cfg.frameID = frameId;
        cfg.generationRect = {0, 0, int(b.width), int(b.height)};
        ffxCheck(api.Configure(&context, &cfg.header), "Configure offscreen FSR FG");
        ffxDispatchDescFrameGenerationPrepareV2 p{};
        p.header.type = FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION_PREPARE_V2;
        p.commandList = b.list.Get();
        p.frameID = frameId;
        p.renderSize = {b.width, b.height};
        p.motionVectorScale = {1, 1};
        p.frameTimeDelta = ms;
        p.reset = reset;
        p.cameraNear = 0.1f;
        p.cameraFar = 1000;
        p.cameraFovAngleVertical = 1.0472f;
        p.cameraUp[1] = p.cameraRight[0] = p.cameraForward[2] = p.viewSpaceToMetersFactor = 1;
        p.depth = ffxApiGetResourceDX12(b.depth.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        p.motionVectors = ffxApiGetResourceDX12(b.motion.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        ffxCheck(api.Dispatch(&context, &p.header), "Prepare FSR interpolation");
        ffxDispatchDescFrameGeneration g{};
        g.header.type = FFX_API_DISPATCH_DESC_TYPE_FRAMEGENERATION;
        g.frameID = frameId;
        g.commandList = b.list.Get();
        g.reset = reset;
        g.presentColor = ffxApiGetResourceDX12(b.color.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        g.outputs[0] = ffxApiGetResourceDX12(b.output.gpu.Get(), FFX_API_RESOURCE_STATE_COMMON);
        g.numGeneratedFrames = 1;
        g.backbufferTransferFunction = FFX_API_BACKBUFFER_TRANSFER_FUNCTION_SRGB;
        g.generationRect = cfg.generationRect;
        g.minMaxLuminance[1] = 100;
        ffxCheck(api.Dispatch(&context, &g.header), "Dispatch FSR interpolation");
    }
};

#if VICE_WITH_NGX
void ngxCheck(NVSDK_NGX_Result r, const char *what) {
    if (NVSDK_NGX_FAILED(r))
        fail(what, r);
}
// NGX is initialized per D3D12 device. Both picture enhancement and DLSS FG
// can be active on this same adapter and release their features independently.
struct NgxSession {
    ComPtr<ID3D12Device> device;
    explicit NgxSession(Bridge &b) : device(b.device) {
        const wchar_t *paths[] = {b.directory.c_str(), b.neuralDirectory.c_str()};
        NVSDK_NGX_FeatureCommonInfo info{};
        info.PathListInfo.Path = paths;
        info.PathListInfo.Length = b.neuralDirectory.empty() ? 1 : 2;
        fs::create_directories(b.cache);
        ngxCheck(NVSDK_NGX_D3D12_Init_with_ProjectID("37362e40-df15-4982-9587-d8be16c87336",
                                                     NVSDK_NGX_ENGINE_TYPE_CUSTOM, "VIce Capture",
                                                     b.cache.c_str(), device.Get(), &info),
                 "Initialize NVIDIA NGX");
    }
    ~NgxSession() { NVSDK_NGX_D3D12_Shutdown1(device.Get()); }
};
std::shared_ptr<NgxSession> ngxSession(Bridge &b) {
    // Providers are constructed on the preview thread.
    static std::weak_ptr<NgxSession> active;
    auto session = active.lock();
    if (!session || session->device.Get() != b.device.Get()) {
        session = std::make_shared<NgxSession>(b);
        active = session;
    }
    return session;
}
struct NgxProvider : Provider {
    std::shared_ptr<NgxSession> session;
    NVSDK_NGX_Handle *feature{};
    NVSDK_NGX_Parameter *params{};
    ~NgxProvider() override {
        if (feature)
            NVSDK_NGX_D3D12_ReleaseFeature(feature);
        if (params)
            NVSDK_NGX_D3D12_DestroyParameters(params);
    }
};
struct Dlss final : NgxProvider {
    unsigned long long frameId{};
    void init(Bridge &b) {
        session = ngxSession(b);
        ngxCheck(NVSDK_NGX_D3D12_GetCapabilityParameters(&params), "Query NVIDIA NGX capabilities");
        int available = 0;
        ngxCheck(params->Get(NVSDK_NGX_Parameter_FrameGeneration_Available, &available),
                 "Query DLSS FG");
        if (!available)
            throw std::runtime_error("DLSS FG unavailable on this adapter or driver (check "
                                     "Hardware-accelerated GPU scheduling)");
        NVSDK_NGX_DLSSG_Create_Params desc{b.width, b.height, DXGI_FORMAT_R8G8B8A8_UNORM,
                                           b.width, b.height, false};
        ngxCheck(NVSDK_NGX_D3D12_DestroyParameters(params), "Release NGX capability query");
        params = nullptr;
        ngxCheck(NVSDK_NGX_D3D12_AllocateParameters(&params), "Allocate DLSS frame parameters");
        ngxCheck(NGX_D3D12_CREATE_DLSSG(b.list.Get(), 1, 1, &feature, params, &desc),
                 "Create NVIDIA DLSS FG");
    }
    void record(Bridge &b, bool reset, float) override {
        using namespace DirectX;
        NVSDK_NGX_D3D12_DLSSG_Eval_Params frame{};
        frame.pBackbuffer = b.color.gpu.Get();
        frame.pDepth = b.depth.gpu.Get();
        frame.pMVecs = b.motion.gpu.Get();
        frame.pOutputInterpFrame = b.output.gpu.Get();
        NVSDK_NGX_DLSSG_Opt_Eval_Params p{};
        p.reset = reset;
        p.cameraMotionIncluded = true;
        p.cameraAspectRatio = float(b.width) / b.height;
        p.cameraFOV = 1.0472f;
        p.cameraNear = 0.1f;
        p.cameraFar = 1000;
        p.cameraRight[0] = p.cameraUp[1] = p.cameraFwd[2] = 1;
        p.mvecScale[0] = p.mvecScale[1] = 1;
        p.motionVectorsInvalidValue = -65504.f;
        auto proj =
            XMMatrixPerspectiveFovLH(p.cameraFOV, p.cameraAspectRatio, p.cameraNear, p.cameraFar);
        auto write = [](float (&out)[4][4], FXMMATRIX mat) {
            XMFLOAT4X4 value;
            XMStoreFloat4x4(&value, mat);
            std::memcpy(out, &value, sizeof(value));
        };
        write(p.cameraViewToClip, proj);
        write(p.clipToCameraView, XMMatrixInverse(nullptr, proj));
        write(p.clipToLensClip, XMMatrixIdentity());
        write(p.clipToPrevClip, XMMatrixIdentity());
        write(p.prevClipToClip, XMMatrixIdentity());
        p.backbufferSubrectSize = p.depthSubrectSize = p.mvecsSubrectSize =
            p.outputInterpSubrectSize = {b.width, b.height};
        for (auto r : {frame.pBackbuffer, frame.pDepth, frame.pMVecs})
            b.transition(r, D3D12_RESOURCE_STATE_COMMON,
                         D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE);
        b.transition(frame.pOutputInterpFrame, D3D12_RESOURCE_STATE_COMMON,
                     D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
        params->Set(NVSDK_NGX_DLSSG_Parameter_BackbufferFrameID, ++frameId);
        ngxCheck(NGX_D3D12_EVALUATE_DLSSG(b.list.Get(), feature, params, &frame, &p),
                 "Evaluate NVIDIA DLSS FG");
        for (auto r : {frame.pBackbuffer, frame.pDepth, frame.pMVecs})
            b.transition(r, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
                         D3D12_RESOURCE_STATE_COMMON);
        b.transition(frame.pOutputInterpFrame, D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
                     D3D12_RESOURCE_STATE_COMMON);
    }
};
struct Neural final : NgxProvider {
    void init(Bridge &b) {
        if (!fs::is_regular_file(b.neuralDirectory / L"nvngx_dlssnr.dll"))
            throw std::runtime_error("Missing local NVIDIA neural-rendering runtime");
        session = ngxSession(b);
        ngxCheck(NVSDK_NGX_D3D12_AllocateParameters(&params), "Allocate neural parameters");
        for (auto key : {"Width","DLSSNR.Width","DLSSNR.InputWidth","DLSSNR.OutputWidth","DLSSNR.Output.Width"})
            params->Set(key, b.width);
        for (auto key : {"Height", "DLSSNR.Height", "DLSSNR.InputHeight", "DLSSNR.OutputHeight",
                         "DLSSNR.Output.Height"})
            params->Set(key, b.height);
        params->Set("CreationNodeMask", 1u);
        params->Set("VisibilityNodeMask", 1u);
        params->Set("DLSSNR.Scale", 1.f);
        params->Set("DLSSNR.ScalingRatio", 1.f);
        params->Set("DLSSNR.Upscaling", 0u);
        ngxCheck(NVSDK_NGX_D3D12_CreateFeature(b.list.Get(), NVSDK_NGX_Feature_Reserved18, params,
                                               &feature),
                 "Create experimental DLSS 5 renderer");
        const char *names[] = {"DLSSNR.Color", "DLSSNR.MVec", "DLSSNR.Depth", "DLSSNR.Output"};
        ID3D12Resource *textures[] = {b.color.gpu.Get(), b.motion.gpu.Get(), b.depth.gpu.Get(),
                                      b.output.gpu.Get()};
        for (size_t i = 0; i < 4; ++i) {
            std::string name = names[i];
            params->Set(names[i], textures[i]);
            params->Set((name + "SubrectWidth").c_str(), b.width);
            params->Set((name + "SubrectHeight").c_str(), b.height);
            params->Set((name + "SubrectBaseX").c_str(), 0u);
            params->Set((name + "SubrectBaseY").c_str(), 0u);
        }
        for (auto key :
             {"DLSSNR.Intensity", "DLSSNR.LocalToneStrength", "DLSSNR.LocalStructureStrength",
              "DLSSNR.SkinStructureStrength", "DLSSNR.MVecScaleX", "DLSSNR.MVecScaleY"})
            params->Set(key, 1.f);
        params->Set("DLSSNR.Enabled", 1u);
        params->Set("DLSSNR.Style", 0);
        params->Set("DLSSNR.DepthInverted", 0u);
    }
    void record(Bridge &b, bool reset, float) override {
        auto common = D3D12_RESOURCE_STATE_COMMON;
        auto input = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        auto output = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        for (auto r : {b.color.gpu.Get(), b.motion.gpu.Get(), b.depth.gpu.Get()})
            b.transition(r, common, input);
        b.transition(b.output.gpu.Get(), common, output);
        params->Set("DLSSNR.Reset", unsigned(reset));
        ngxCheck(NVSDK_NGX_D3D12_EvaluateFeature(b.list.Get(), feature, params, nullptr),
                 "Evaluate experimental DLSS 5 renderer");
        for (auto r : {b.color.gpu.Get(), b.motion.gpu.Get(), b.depth.gpu.Get()})
            b.transition(r, input, common);
        b.transition(b.output.gpu.Get(), output, common);
    }
};
#endif
} // namespace
std::unique_ptr<Provider> makeFsr(Bridge &b) { return std::make_unique<Fsr>(b); }
std::unique_ptr<Provider> makeUpscaler(Bridge &b) { return std::make_unique<Upscaler>(b); }
#if VICE_WITH_NGX
std::unique_ptr<Provider> makeNeural(Bridge &b) {
    auto provider = std::make_unique<Neural>();
    provider->init(b);
    return provider;
}
std::unique_ptr<Provider> makeDlss(Bridge &b) {
    auto p = std::make_unique<Dlss>();
    p->init(b);
    return p;
}
#else
std::unique_ptr<Provider> makeNeural(Bridge &) { throw std::runtime_error("Install the optional NGX effects build for DLSS neural rendering"); }
std::unique_ptr<Provider> makeDlss(Bridge &) { throw std::runtime_error("Install the optional NGX effects build for DLSS frame generation"); }
#endif
