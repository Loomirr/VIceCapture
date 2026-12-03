// A synchronous NVENC session owned by the replay worker. No recording call
// is made on the rendering thread. Replay can use intra-only or short, closed GOPs.
#define WIN32_LEAN_AND_MEAN
#include "nvEncodeAPI.h"
#include <cstring>
#include <new>
#include <windows.h>

struct Encoder
{
    HMODULE driver{};
    NV_ENCODE_API_FUNCTION_LIST api{};
    void *session{};
    NV_ENC_INPUT_PTR input{};
    NV_ENC_OUTPUT_PTR output{};
    unsigned w{}, h{}, gop{}, index{}, rowBytes{};
    NV_ENC_BUFFER_FORMAT format{};
    ~Encoder()
    {
        if (output)
            api.nvEncDestroyBitstreamBuffer(session, output);
        if (input)
            api.nvEncDestroyInputBuffer(session, input);
        if (session)
            api.nvEncDestroyEncoder(session);
        if (driver)
            FreeLibrary(driver);
    }
};
#define NV_TRY(call)                                                                                                   \
    do                                                                                                                 \
    {                                                                                                                  \
        NVENCSTATUS status = (call);                                                                                   \
        if (status != NV_ENC_SUCCESS)                                                                                  \
            return int(status);                                                                                        \
    } while (0)
static int open_encoder(void *cuda, unsigned w, unsigned h, unsigned fps, unsigned gop, bool hdr, Encoder **result)
{
    *result = new (std::nothrow) Encoder();
    if (!*result)
        return -1;
    Encoder &e = **result;
    e.w = w;
    e.h = h;
    e.gop = gop ? gop : 1;
    e.format = hdr ? NV_ENC_BUFFER_FORMAT_YUV420_10BIT : NV_ENC_BUFFER_FORMAT_NV12;
    e.rowBytes = hdr ? w * 2 : w;
    const GUID codec = hdr ? NV_ENC_CODEC_HEVC_GUID : NV_ENC_CODEC_H264_GUID;
    e.driver = LoadLibraryExW(L"nvEncodeAPI64.dll", nullptr, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!e.driver)
        return -2;
    auto load = reinterpret_cast<NVENCSTATUS(NVENCAPI *)(NV_ENCODE_API_FUNCTION_LIST *)>(
        GetProcAddress(e.driver, "NvEncodeAPICreateInstance"));
    if (!load)
        return -3;
    e.api.version = NV_ENCODE_API_FUNCTION_LIST_VER;
    NV_TRY(load(&e.api));
    NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS open{};
    open.version = NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER;
    open.device = cuda;
    open.deviceType = NV_ENC_DEVICE_TYPE_CUDA;
    open.apiVersion = NVENCAPI_VERSION;
    NV_TRY(e.api.nvEncOpenEncodeSessionEx(&open, &e.session));
    if (hdr) {
        NV_ENC_CAPS_PARAM query{};
        query.version = NV_ENC_CAPS_PARAM_VER;
        query.capsToQuery = NV_ENC_CAPS_SUPPORT_10BIT_ENCODE;
        int supported = 0;
        NV_TRY(e.api.nvEncGetEncodeCaps(e.session, codec, &query, &supported));
        if (!supported) return NV_ENC_ERR_UNSUPPORTED_PARAM;
    }
    NV_ENC_PRESET_CONFIG preset{};
    preset.version = NV_ENC_PRESET_CONFIG_VER;
    preset.presetCfg.version = NV_ENC_CONFIG_VER;
    NV_TRY(e.api.nvEncGetEncodePresetConfigEx(e.session, codec, NV_ENC_PRESET_P3_GUID,
                                              NV_ENC_TUNING_INFO_LOW_LATENCY, &preset));
    auto &cfg = preset.presetCfg;
    cfg.gopLength = e.gop;
    cfg.frameIntervalP = 1;
    cfg.rcParams.enableLookahead = 0;
    cfg.rcParams.enableTemporalAQ = 0;
    cfg.rcParams.rateControlMode = NV_ENC_PARAMS_RC_VBR;
    cfg.rcParams.averageBitRate = (e.gop > 1 ? 200000 : 400000) * fps;
    cfg.rcParams.maxBitRate = (e.gop > 1 ? 450000 : 800000) * fps;
    cfg.rcParams.vbvBufferSize = 8000000;
    if (hdr) {
        cfg.profileGUID = NV_ENC_HEVC_PROFILE_MAIN10_GUID;
        auto &hevc = cfg.encodeCodecConfig.hevcConfig;
        hevc.inputBitDepth = NV_ENC_BIT_DEPTH_10;
        hevc.outputBitDepth = NV_ENC_BIT_DEPTH_10;
        hevc.idrPeriod = e.gop;
        hevc.repeatSPSPPS = 1;
    } else {
        auto &h264 = cfg.encodeCodecConfig.h264Config;
        h264.idrPeriod = e.gop;
        h264.repeatSPSPPS = 1;
    }
    auto &vui = hdr ? cfg.encodeCodecConfig.hevcConfig.hevcVUIParameters
                    : cfg.encodeCodecConfig.h264Config.h264VUIParameters;
    vui.videoSignalTypePresentFlag = 1;
    vui.colourDescriptionPresentFlag = 1;
    vui.colourPrimaries = hdr ? NV_ENC_VUI_COLOR_PRIMARIES_BT2020 : NV_ENC_VUI_COLOR_PRIMARIES_BT709;
    vui.transferCharacteristics = hdr ? NV_ENC_VUI_TRANSFER_CHARACTERISTIC_SMPTE2084 : NV_ENC_VUI_TRANSFER_CHARACTERISTIC_BT709;
    vui.colourMatrix = hdr ? NV_ENC_VUI_MATRIX_COEFFS_BT2020_NCL : NV_ENC_VUI_MATRIX_COEFFS_BT709;
    NV_ENC_INITIALIZE_PARAMS init{};
    init.version = NV_ENC_INITIALIZE_PARAMS_VER;
    init.encodeGUID = codec;
    init.presetGUID = NV_ENC_PRESET_P3_GUID;
    init.tuningInfo = NV_ENC_TUNING_INFO_LOW_LATENCY;
    init.encodeWidth = w;
    init.encodeHeight = h;
    init.darWidth = w;
    init.darHeight = h;
    init.frameRateNum = fps;
    init.frameRateDen = 1;
    init.enablePTD = 1;
    init.encodeConfig = &cfg;
    NV_TRY(e.api.nvEncInitializeEncoder(e.session, &init));
    NV_ENC_CREATE_INPUT_BUFFER input{};
    input.version = NV_ENC_CREATE_INPUT_BUFFER_VER;
    input.width = w;
    input.height = h;
    input.bufferFmt = e.format;
    NV_TRY(e.api.nvEncCreateInputBuffer(e.session, &input));
    e.input = input.inputBuffer;
    NV_ENC_CREATE_BITSTREAM_BUFFER output{};
    output.version = NV_ENC_CREATE_BITSTREAM_BUFFER_VER;
    NV_TRY(e.api.nvEncCreateBitstreamBuffer(e.session, &output));
    e.output = output.bitstreamBuffer;
    return 0;
}
extern "C" int vice_encoder_open(void *cuda, unsigned w, unsigned h, unsigned fps, unsigned gop, Encoder **result)
{
    return open_encoder(cuda, w, h, fps, gop, false, result);
}
extern "C" int vice_hevc_open(void *cuda, unsigned w, unsigned h, unsigned fps, Encoder **result)
{
    return open_encoder(cuda, w, h, fps, 1, true, result);
}
extern "C" int vice_encoder_frame(Encoder *e, const unsigned char *pixels, const unsigned char **data, unsigned *size)
{
    NV_ENC_LOCK_INPUT_BUFFER lock{};
    lock.version = NV_ENC_LOCK_INPUT_BUFFER_VER;
    lock.inputBuffer = e->input;
    NV_TRY(e->api.nvEncLockInputBuffer(e->session, &lock));
    for (unsigned y = 0; y < e->h + e->h / 2; y++)
        std::memcpy(static_cast<unsigned char *>(lock.bufferDataPtr) + size_t(y) * lock.pitch, pixels + size_t(y) * e->rowBytes,
                    e->rowBytes);
    NV_TRY(e->api.nvEncUnlockInputBuffer(e->session, e->input));
    NV_ENC_PIC_PARAMS pic{};
    pic.version = NV_ENC_PIC_PARAMS_VER;
    pic.inputWidth = e->w;
    pic.inputHeight = e->h;
    pic.pictureStruct = NV_ENC_PIC_STRUCT_FRAME;
    pic.bufferFmt = e->format;
    pic.inputBuffer = e->input;
    pic.outputBitstream = e->output;
    if (e->index % e->gop == 0)
        pic.encodePicFlags = NV_ENC_PIC_FLAG_FORCEIDR | NV_ENC_PIC_FLAG_OUTPUT_SPSPPS;
    NV_TRY(e->api.nvEncEncodePicture(e->session, &pic));
    NV_ENC_LOCK_BITSTREAM bits{};
    bits.version = NV_ENC_LOCK_BITSTREAM_VER;
    bits.outputBitstream = e->output;
    NV_TRY(e->api.nvEncLockBitstream(e->session, &bits));
    *data = static_cast<const unsigned char *>(bits.bitstreamBufferPtr);
    *size = bits.bitstreamSizeInBytes;
    ++e->index;
    return 0;
}
extern "C" int vice_encoder_unlock(Encoder *e)
{
    return e->api.nvEncUnlockBitstream(e->session, e->output);
}
extern "C" void vice_encoder_next_idr(Encoder *e)
{
    e->index = 0;
}
extern "C" void vice_encoder_close(Encoder *e)
{
    delete e;
}
