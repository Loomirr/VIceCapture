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
