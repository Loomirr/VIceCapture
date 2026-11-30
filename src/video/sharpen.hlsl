float3 tapAt(float2 uv,float2 offset) {
    return image0.SampleLevel(pointSampler,uv + offset / size,0).rgb;
}
// The sharpen-only CAS kernel uses local linear-light min/max headroom.
// Based on AMD FidelityFX CAS (MIT), see third_party/cas/LICENSE.txt.
float3 linearRgb(float3 c) {return c*c;}
float4 finalCas(Vertex v):SV_Target {
    float3 c=tapAt(v.uv,0), e=linearRgb(c);
    float3 b=linearRgb(tapAt(v.uv,float2(0,-1))), d=linearRgb(tapAt(v.uv,float2(-1,0)));
    float3 f=linearRgb(tapAt(v.uv,float2(1,0))), h=linearRgb(tapAt(v.uv,float2(0,1)));
    float3 mn=min(e,min(min(b,d),min(f,h))), mx=max(e,max(max(b,d),max(f,h)));
    float3 w=-sqrt(saturate(min(mn,1-mx)/max(mx,0.00001)))*.2;
    float3 sharp=sqrt(saturate((e+w*(b+d+f+h))/(1+4*w)));
    return float4(lerp(c,sharp,inputFormat*.01),1);
}
float4 finalLuma(Vertex v):SV_Target {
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
