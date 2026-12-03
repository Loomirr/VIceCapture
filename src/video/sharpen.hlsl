float3 tapAt(float2 uv,float2 offset) {
    return image0.SampleLevel(pointSampler,uv + offset / size,0).rgb;
}

static const float3 rec2020Y = float3(0.2627, 0.6780, 0.0593);

float hdrLuminance(float2 uv, float2 offset) {
    return dot(pqToNits(tapAt(uv, offset)), rec2020Y);
}

// PQ describes absolute light. Sharpen luminance in nits, then apply one gain
// to the linear BT.2020 channels to preserve the pixel's chromaticity.
float4 sharpenHdr(float2 uv, bool cas) {
    float radius = cas ? 1 : (options & 255);
    float3 center = tapAt(uv, 0);
    float3 rgb = pqToNits(center);
    float y = dot(rgb, rec2020Y);
    float4 near = float4(hdrLuminance(uv, float2(-radius, 0)),
                         hdrLuminance(uv, float2(radius, 0)),
                         hdrLuminance(uv, float2(0, -radius)),
                         hdrLuminance(uv, float2(0, radius)));
    float lo = min(y, min(min(near.x, near.y), min(near.z, near.w)));
    float hi = max(y, max(max(near.x, near.y), max(near.z, near.w)));
    if (hi == lo || y < 1e-6) return float4(center, 1);
    float mean = dot(near, 0.25);
    float delta;
    if (cas) {
        float weight = -0.2 * sqrt(saturate(min(lo, 10000.0 - hi) / max(hi, 1e-6)));
        delta = 4 * weight * (mean - y) / (1 + 4 * weight);
    } else {
        float threshold = ((options >> 8) & 255) / 1020.0 * hi;
        delta = 1.5 * sign(y - mean) * max(abs(y - mean) - threshold, 0);
    }
    float detail = clamp(delta * (inputFormat * 0.01), lo - y, hi - y);
    if (detail == 0) return float4(center, 1);
    float gain = min((y + detail) / y, 10000.0 / max(max(rgb.r, rgb.g), rgb.b));
    return float4(nitsToPq(rgb * gain), 1);
}

// The sharpen-only CAS kernel uses local linear-light min/max headroom.
// Based on AMD FidelityFX CAS (MIT), see third_party/cas/LICENSE.txt.
float3 linearRgb(float3 c) {return c*c;}
float4 finalCas(Vertex v):SV_Target {
    if ((options & 0x10000) != 0) return sharpenHdr(v.uv, true);
    float3 c=tapAt(v.uv,0), e=linearRgb(c);
    float3 b=linearRgb(tapAt(v.uv,float2(0,-1))), d=linearRgb(tapAt(v.uv,float2(-1,0)));
    float3 f=linearRgb(tapAt(v.uv,float2(1,0))), h=linearRgb(tapAt(v.uv,float2(0,1)));
    float3 mn=min(e,min(min(b,d),min(f,h))), mx=max(e,max(max(b,d),max(f,h)));
    float3 w=-sqrt(saturate(min(mn,1-mx)/max(mx,0.00001)))*.2;
    float3 sharp=sqrt(saturate((e+w*(b+d+f+h))/(1+4*w)));
    return float4(lerp(c,sharp,inputFormat*.01),1);
}
float4 finalLuma(Vertex v):SV_Target {
    if ((options & 0x10000) != 0) return sharpenHdr(v.uv, false);
    float radius=options & 255;
    float threshold=(options>>8)/1020.;
    float3 center=tapAt(v.uv,0);
    float l=lumaAt(center);
    float4 near=float4(lumaAt(tapAt(v.uv,float2(-radius,0))),lumaAt(tapAt(v.uv,float2(radius,0))),
        lumaAt(tapAt(v.uv,float2(0,-radius))),lumaAt(tapAt(v.uv,float2(0,radius))));
    float delta=l-dot(near,.25);
    float boost=sign(delta)*max(abs(delta)-threshold,0)*inputFormat*.015;
    float lo=min(l,min(min(near.x,near.y),min(near.z,near.w)));
    float hi=max(l,max(max(near.x,near.y),max(near.z,near.w)));
    return float4(saturate(center+clamp(boost,lo-l,hi-l)),1);
}
