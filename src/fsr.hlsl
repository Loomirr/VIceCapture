float4 FsrEasuRF(float2 uv) { return image0.GatherRed(pointSampler, uv); }
float4 FsrEasuGF(float2 uv) { return image0.GatherGreen(pointSampler, uv); }
float4 FsrEasuBF(float2 uv) { return image0.GatherBlue(pointSampler, uv); }
float4 FsrRcasLoadF(int2 p) {
    int2 pixel = clamp(p, int2(0, 0), int2(size) - 1);
    // RCAS reads on the output grid. For a smaller preview, sample each tap
    // directly from the capture rather than writing and rereading a scaled frame.
    if (options == 3)
        return image0.SampleLevel(smoothSampler, (float2(pixel) + 0.5) / size, 0);
    return image0.Load(int3(pixel, 0));
}
void FsrRcasInputF(inout float r, inout float g, inout float b) {}

float4 upscaleFsr(Vertex vertex) : SV_Target {
    uint4 c0, c1, c2, c3;
    FsrEasuCon(c0, c1, c2, c3, size.x, size.y, size.x, size.y, float(inputFormat), float(options));
    float3 rgb;
    FsrEasuF(rgb, uint2(vertex.position.xy), c0, c1, c2, c3);
    return float4(rgb,1);
}

float4 sharpenFsr(Vertex vertex) : SV_Target {
    uint4 c;
    FsrRcasCon(c, 2.0 * (1.0 - float(inputFormat) / 100.0));
    float3 rgb;
    FsrRcasF(rgb.r, rgb.g, rgb.b, min(uint2(vertex.uv*size),uint2(size)-1), c);
    return float4(rgb,1);
}
