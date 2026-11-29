cbuffer View : register(b0) {
    float2 size;
    uint inputFormat;
    uint options;
};

Texture2D<float4> image0 : register(t0);
Texture2D<float4> image1 : register(t1);
Texture2D<float4> motionField : register(t2);
SamplerState smoothSampler : register(s0);
SamplerState pointSampler : register(s1);

struct Vertex {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
};

Vertex fullscreenVertex(uint id : SV_VertexID) {
    Vertex vertex;
    vertex.uv = float2((id << 1) & 2, id & 2);
    vertex.position = float4(vertex.uv.x * 2 - 1, 1 - vertex.uv.y * 2, 0, 1);
    return vertex;
}

float4 convert(Vertex vertex) : SV_Target {
    float2 uv = vertex.uv;
    if (options & 4) uv.y = 1 - uv.y;
    if (inputFormat == 0) return float4(image0.SampleLevel(pointSampler, uv, 0).rgb, 1);

    float luma;
    float2 chroma;
    if (inputFormat == 1) {
        luma = image0.SampleLevel(pointSampler, uv, 0).r;
        chroma = image1.SampleLevel(smoothSampler, uv, 0).rg;
    } else {
        uint2 pixel = min(uint2(uv * size), uint2(size) - 1);
        float4 packed = image0.Load(int3(pixel.x / 2, pixel.y, 0));
        if (inputFormat == 2) {
            luma = (pixel.x & 1) ? packed.b : packed.r;
            chroma = packed.ga;
        } else {
            luma = (pixel.x & 1) ? packed.a : packed.g;
            chroma = packed.rb;
        }
    }
    float y = (options & 1) ? luma : (luma - 16.0 / 255) * (255.0 / 219);
    float2 uvCentered = (chroma - 128.0 / 255) * ((options & 1) ? 1 : (255.0 / 224));
    float3 rgb;
    if (options & 2) {
        rgb = y + float3(1.402 * uvCentered.y, dot(float2(-0.344136, -0.714136), uvCentered), 1.772 * uvCentered.x);
    } else {
        rgb = y + float3(1.5748 * uvCentered.y, dot(float2(-0.187324, -0.468124), uvCentered), 1.8556 * uvCentered.x);
    }
    return float4(saturate(rgb), 1);
}

float4 display(Vertex vertex) : SV_Target {
    if (options == 0) return image0.SampleLevel(pointSampler, vertex.uv, 0);
    float3 center = image0.SampleLevel(smoothSampler, vertex.uv, 0).rgb;
    if (options == 2) {
        float2 texel = 0.65 / size;
        float3 neighbors =
            image0.SampleLevel(smoothSampler, vertex.uv + float2(texel.x, 0), 0).rgb
            + image0.SampleLevel(smoothSampler, vertex.uv - float2(texel.x, 0), 0).rgb
            + image0.SampleLevel(smoothSampler, vertex.uv + float2(0, texel.y), 0).rgb
            + image0.SampleLevel(smoothSampler, vertex.uv - float2(0, texel.y), 0).rgb;
        center = saturate(center + (center - neighbors * 0.25) * 0.42);
    }
    return float4(center, 1);
}

// Apply the working-resolution enhancement delta to the original SDR capture.
float4 neuralBlend(Vertex vertex) : SV_Target {
    float3 original = image0.SampleLevel(pointSampler, vertex.uv, 0).rgb;
    float3 input = image1.SampleLevel(smoothSampler, vertex.uv, 0).rgb;
    float3 enhanced = motionField.SampleLevel(smoothSampler, vertex.uv, 0).rgb;
    return float4(saturate(original + (enhanced - input) * (options / 100.0)), 1);
}

// Both sides use the same full-picture UV. Keep the divider inside the raw side.
float4 originalWipe(Vertex vertex) : SV_Target {
    bool vertical = options < 2;
    uint axis = vertical ? uint(vertex.uv.x * size.x) : uint(vertex.uv.y * size.y);
    bool first = (options & 1) == 0;
    if ((axis < inputFormat) != first) discard;
    if (axis == (first ? inputFormat - 1 : inputFormat)) return float4(0.61,0.84,1,1);
    return float4(image0.SampleLevel(smoothSampler,vertex.uv,0).rgb,1);
}

float lumaAt(float3 rgb) {
    return dot(rgb, float3(0.2126, 0.7152, 0.0722));
}

float matchCost(float2 center, float2 shift) {
    float cost = 0;
    [unroll] for (int y = -6; y <= 6; y += 4) {
        [unroll] for (int x = -6; x <= 6; x += 4) {
            float2 p = center + float2(x, y);
            float a = lumaAt(image0.SampleLevel(pointSampler, (p - shift) / size, 0).rgb);
            float b = lumaAt(image1.SampleLevel(pointSampler, (p + shift) / size, 0).rgb);
            cost += abs(a - b);
        }
    }
    return cost * (1.0 / 16) + dot(abs(shift), float2(0.0008, 0.0008));
}

float4 estimate(Vertex vertex) : SV_Target {
    float2 center = min(floor(vertex.position.xy) * 16 + 8, size - 1);
    float2 best = 0;
    float score = matchCost(center, best);
    if (score < 0.006) return float4(0, 0, score, 1);
    float coarseStep = options == 0 ? 3 : (options == 1 ? 5 : 8);
    [loop] for (int y = -2; y <= 2; ++y) {
        [loop] for (int x = -2; x <= 2; ++x) {
            float2 candidate = float2(x, y) * coarseStep;
            float candidateScore = matchCost(center, candidate);
            if (candidateScore < score) {
                score = candidateScore;
                best = candidate;
            }
        }
    }
    float2 coarse = best;
    [loop] for (int fy = -1; fy <= 1; ++fy) {
        [loop] for (int fx = -1; fx <= 1; ++fx) {
            float2 candidate = coarse + float2(fx, fy) * max(1, floor(coarseStep / 2));
            float candidateScore = matchCost(center, candidate);
            if (candidateScore < score) {
                score = candidateScore;
                best = candidate;
            }
        }
    }
    return float4(best, score, 1);
}

float4 synthesize(Vertex vertex) : SV_Target {
    float2 grid = ceil(size / 16);
    float3 flow = motionField.SampleLevel(smoothSampler, vertex.position.xy / (grid * 16), 0).xyz;
    float2 shift = flow.xy / size;
    float t = asfloat(inputFormat);
    float3 previous = image0.SampleLevel(smoothSampler, vertex.uv - shift * (2 * t), 0).rgb;
    float3 current = image1.SampleLevel(smoothSampler, vertex.uv + shift * (2 * (1 - t)), 0).rgb;
    float disagreement = abs(lumaAt(previous) - lumaAt(current));
    float confidence = 1 - smoothstep(0.07, 0.21, max(disagreement, flow.z));
    float3 forward = image1.SampleLevel(smoothSampler, vertex.uv, 0).rgb;
    return float4(lerp(forward, lerp(previous, current, t), confidence), 1);
}

float2 exportMotion(Vertex vertex) : SV_Target {
    float2 grid = ceil(size / 16);
    return -2 * motionField.SampleLevel(smoothSampler, vertex.position.xy / (grid * 16), 0).xy;
}
