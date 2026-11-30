cbuffer Treatment : register(b1) {
    float4 mapBox;
    float4 textBox;
    float4 grade;   // adaptive detail, look blend, look selector, LUT size
    float4 lutMin;
    float4 lutMax;
};
float3 lookupSlice(float3 pos, float slice) {
    float n = grade.w;
    float2 uv = float2((pos.x + .5)/n, (slice*n + pos.y + .5)/(n*n));
    return image1.SampleLevel(smoothSampler, uv, 0).rgb;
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
    float3 color=c;
    if(grade.z==1) color=c*float3(1.055,1.015,.945)+float3(.012,0,-.008);
    if(grade.z==2) color=c*float3(.94,1.008,1.065)+float3(0,.005,.015);
    if(grade.z==3) {
        float3 pos=saturate((c-lutMin.rgb)/(lutMax.rgb-lutMin.rgb))*(grade.w-1);
        color=lerp(lookupSlice(pos,floor(pos.z)),lookupSlice(pos,ceil(pos.z)),frac(pos.z));
    }
    return float4(saturate(lerp(c,color,grade.y)),1);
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
    return float4(c,1);
}
