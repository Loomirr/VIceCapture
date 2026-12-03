// Each RGBA8 texel holds four consecutive NV12 bytes for asynchronous readback.
float3 replayColor(float2 position) {
    uint width, height;
    image0.GetDimensions(width, height);
    float2 origin = float2(inputFormat & 65535, inputFormat >> 16);
    float2 extent = float2(options & 65535, options >> 16);
    return image0.SampleLevel(smoothSampler, (origin + position / size * extent) / float2(width,height), 0).rgb;
}
float4 packReplay(Vertex vertex) : SV_Target {
    uint2 index = uint2(vertex.position.xy);
    float4 packed;
    [unroll] for (uint i = 0; i < 4; ++i) {
        uint x = index.x * 4 + i;
        if (index.y < uint(size.y)) {
            float3 rgb = replayColor(float2(x, index.y) + .5);
            packed[i] = (16 + 219 * dot(rgb,float3(.2126,.7152,.0722))) / 255;
        } else {
            float2 p = float2(x & ~1u, (index.y - uint(size.y)) * 2) + .5;
            float3 c = (replayColor(p) + replayColor(p + float2(1,0)) +
                        replayColor(p + float2(0,1)) + replayColor(p + 1)) * .25;
            float y = dot(c,float3(.2126,.7152,.0722));
            float chroma = (x & 1) ? (c.r-y)/1.5748 : (c.b-y)/1.8556;
            packed[i] = (128 + 224 * chroma) / 255;
        }
    }
    return packed;
}

// The upper rows carry the normal SDR sharing image. The lower rows hold
// two little-endian P010 words per texel from the final ten-bit PQ surface.
float3 replayPq(float2 position) {
    uint width, height;
    image1.GetDimensions(width, height);
    float2 origin = float2(inputFormat & 65535, inputFormat >> 16);
    float2 extent = float2(options & 65535, options >> 16);
    return image1.SampleLevel(smoothSampler, (origin + position / size * extent) / float2(width, height), 0).rgb;
}
float4 packReplayHdr(Vertex vertex) : SV_Target {
    uint2 index = uint2(vertex.position.xy);
    uint height = uint(size.y);
    uint sdrRows = height + height / 2;
    if (index.y < sdrRows) return packReplay(vertex);
    uint row = index.y - sdrRows;
    uint y = row / 2;
    uint x = (row & 1) * (uint(size.x) / 2) + index.x * 2;
    const float3 luma = float3(.2627, .6780, .0593);
    float2 code;
    if (y < height) {
        code = 64 + 876 * float2(dot(replayPq(float2(x, y) + .5), luma),
                                 dot(replayPq(float2(x + 1, y) + .5), luma));
    } else {
        float2 p = float2(x, (y - height) * 2) + .5;
        float3 rgb = .25 * (replayPq(p) + replayPq(p + float2(1, 0))
                         + replayPq(p + float2(0, 1)) + replayPq(p + 1));
        float yy = dot(rgb, luma);
        code = 512 + 896 * float2((rgb.b - yy) / 1.8814, (rgb.r - yy) / 1.4746);
    }
    uint2 word = uint2(round(clamp(code, 0, 1023))) << 6;
    return float4(word.x & 255, word.x >> 8, word.y & 255, word.y >> 8) / 255.0;
}
