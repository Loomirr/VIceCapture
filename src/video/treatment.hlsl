cbuffer Treatment : register(b1) {
    float4 mapBox;
    float4 textBox;
    float4 grade;   // adaptive detail, look blend, look selector, LUT size
    float4 lutMin;
    float4 lutMax;
    float4 deband;
};
float3 lookupSlice(float3 pos, float slice) {
    float n = grade.w;
    float2 uv = float2((pos.x + .5)/n, (slice*n + pos.y + .5)/(n*n));
    return image1.SampleLevel(smoothSampler, uv, 0).rgb;
}
// Sample both sides of shallow steps. Reject neighborhoods with contrasting
// colors or fine detail. Stable sub-code-value dither survives 8-bit output.
float3 debandGradient(float2 uv, float3 center, float strength) {
    float radius = clamp(size.y / 125.0, 3.0, 13.0);
    float2 dx = float2(radius, radius * .375) / size;
    float2 dy = float2(-radius * .375, radius) / size;
    float3 a = image0.SampleLevel(smoothSampler, uv + dx, 0).rgb;
    float3 b = image0.SampleLevel(smoothSampler, uv - dx, 0).rgb;
    float3 c = image0.SampleLevel(smoothSampler, uv + dy, 0).rgb;
    float3 d = image0.SampleLevel(smoothSampler, uv - dy, 0).rgb;
    float3 span = max(center,max(max(a,b),max(c,d))) - min(center,min(min(a,b),min(c,d)));
    float range = max(span.r,max(span.g,span.b));
    float gate = 1.0 - smoothstep(6.0/255.0, 14.0/255.0, range);
    float3 mean = (a+b+c+d)*.25;
    float noise = frac(52.9829189*frac(dot(floor(uv*size),float2(.06711056,.00583715))))-.5;
    float mixAmount = strength * gate * saturate(range * 255.);
    return saturate(center + mixAmount*(mean-center + noise/255.));
}
float4 gradeCapture(Vertex v) : SV_Target {
    float2 uv=v.uv;
    float3 c=image0.SampleLevel(pointSampler, uv, 0).rgb;
    if (grade.x>0) {
        float2 d=1.0/size;
        float3 l=image0.SampleLevel(pointSampler, uv-float2(d.x,0),0).rgb;
        float3 r=image0.SampleLevel(pointSampler, uv+float2(d.x,0),0).rgb;
        float3 t=image0.SampleLevel(pointSampler, uv-float2(0,d.y),0).rgb;
        float3 b=image0.SampleLevel(pointSampler, uv+float2(0,d.y),0).rgb;
        float2 slope=float2(lumaAt(r-l),lumaAt(b-t));
        float2 axis=abs(slope.x)>abs(slope.y)?float2(2*d.x,0):float2(0,2*d.y);
        float wide=abs(lumaAt(image0.SampleLevel(pointSampler,uv+axis,0).rgb-image0.SampleLevel(pointSampler,uv-axis,0).rgb));
        float narrow=max(abs(slope.x),abs(slope.y));
        // A broad ramp has a larger two-pixel gradient. Crisp steps and flat areas need no boost.
        float soft=saturate((wide-narrow)*12.0)*smoothstep(.01,.07,wide);
        c=saturate(c+clamp(c-(l+r+t+b)*.25,-.08,.08)*(grade.x*2.5*soft));
    }
    if (deband.x > 0) c = debandGradient(uv,c,deband.x);
    float3 color=c;
    if(grade.z==1) color=c*float3(1.055,1.015,.945)+float3(.012,0,-.008);
    if(grade.z==2) color=c*float3(.94,1.008,1.065)+float3(0,.005,.015);
    if(grade.z==3) {
        float3 pos=saturate((c-lutMin.rgb)/(lutMax.rgb-lutMin.rgb))*(grade.w-1);
        color=lerp(lookupSlice(pos,floor(pos.z)),lookupSlice(pos,ceil(pos.z)),frac(pos.z));
    }
    return float4(saturate(lerp(c,color,grade.y)),1);
}
float4 gradeHdrCapture(Vertex v) : SV_Target {
    int3 pixel = int3(v.position.xy, 0);
    float3 pq = image0.Load(pixel).rgb;
    float3 raw = image1.Load(pixel).rgb;
    float3 graded = motionField.Load(pixel).rgb;
    if (all(raw == graded)) return float4(pq, 1);
    float3 nits = pqToNits(pq);
    float luminance = dot(nits, float3(.2627, .6780, .0593));
    float3 source = srgbDecode(raw);
    // Native capture's SDR shoulder divides by (100 + luminance). On RTX-converted
    // input, preserve the converter's local expansion and transform only the grade delta.
    float scale = inputFormat == 0 ? 100.0 + luminance :
        clamp(luminance / max(dot(source, float3(.2126, .7152, .0722)), .01), 100., 10000.);
    float3 delta = rec709To2020(srgbDecode(graded) - source);
    return float4(nitsToPq(max(0, nits + scale * delta)), 1);
}
// Reconstruct diagonal edges on a larger output grid from the four input texels.
float4 adaptiveScale(Vertex v) : SV_Target {
    float2 pos=v.uv*size-.5, f=frac(pos), base=(floor(pos)+.5)/size;
    float2 d=1./size;
    float3 a=image0.SampleLevel(pointSampler,base,0).rgb, b=image0.SampleLevel(pointSampler,base+float2(d.x,0),0).rgb;
    float3 c=image0.SampleLevel(pointSampler,base+float2(0,d.y),0).rgb, e=image0.SampleLevel(pointSampler,base+d,0).rgb;
    float3 bilinear=lerp(lerp(a,b,f.x),lerp(c,e,f.x),f.y);
    float ad=abs(lumaAt(a-e)), bc=abs(lumaAt(b-c));
    float3 diagonal;
    if(ad<bc) diagonal=f.x>f.y ? a*(1-f.x)+b*(f.x-f.y)+e*f.y : a*(1-f.y)+c*(f.y-f.x)+e*f.x;
    else diagonal=f.x+f.y<1 ? a*(1-f.x-f.y)+b*f.x+c*f.y : e*(f.x+f.y-1)+b*(1-f.y)+c*(1-f.x);
    return float4(lerp(bilinear,diagonal,grade.x*smoothstep(.025,.2,abs(ad-bc))),1);
}
bool inBox(float2 uv,float4 box) {return all(uv>=box.xy)&&all(uv<box.zw);}
float4 retainHud(Vertex v) : SV_Target {
    if(!inBox(v.uv,mapBox) && !inBox(v.uv,textBox)) discard;
    float3 c=image0.SampleLevel(smoothSampler,v.uv,0).rgb;
    if(!inBox(v.uv,mapBox)) {
        float val=lumaAt(c);
        float2 dx=float2(2.0/size.x,0),dy=float2(0,2.0/size.y);
        float4 near=float4(lumaAt(image0.SampleLevel(smoothSampler,v.uv-dx,0).rgb),lumaAt(image0.SampleLevel(smoothSampler,v.uv+dx,0).rgb),lumaAt(image0.SampleLevel(smoothSampler,v.uv-dy,0).rgb),lumaAt(image0.SampleLevel(smoothSampler,v.uv+dy,0).rgb));
        if(!(val>.68 && max(c.r,max(c.g,c.b))-min(c.r,min(c.g,c.b))<.20 && any(near<.42)) && !(val<.39 && any(near>.74))) discard;
    }
    // Classify strokes on the SDR reference, then restore in the destination's
    // encoding. Native and capture-converted HDR retain the original PQ codes.
    if (inputFormat == 1) return float4(image1.SampleLevel(smoothSampler, v.uv, 0).rgb, 1);
    if (inputFormat == 2) return float4(sdrToPq(c), 1);
    return float4(c,1);
}
