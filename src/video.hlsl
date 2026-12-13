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

// Fade the camera offset to zero at the frame boundary. This keeps the full
// viewport covered without exposing an opposite edge or zooming the picture.
float4 predictPan(Vertex v) : SV_Target {
    float2 shift = asfloat(uint2(inputFormat, options));
    float2 border = min(v.uv, 1.0 - v.uv);
    float2 weight = smoothstep(0.0, max(abs(shift)*3.0, 0.035), border);
    float2 uv = v.uv - shift * min(weight.x, weight.y);
    return image0.SampleLevel(smoothSampler, saturate(uv), 0);
}

// ST 2084 EOTF, BT.2020 to BT.709, and a luminance-preserving SDR shoulder.
float3 pqToNits(float3 pq) {
    float3 p = pow(pq, 32.0 / 2523.0);
    float3 pqPower = max(p - 3424.0 / 4096.0, 0) / (2413.0 / 128.0 - 2392.0 / 128.0 * p);
    return 10000.0 * pow(pqPower, 16384.0 / 2610.0);
}
float3 nitsToPq(float3 nits) {
    float3 p = pow(saturate(nits / 10000.0), 2610.0 / 16384.0);
    return pow((3424.0 / 4096.0 + (2413.0 / 128.0) * p) / (1 + (2392.0 / 128.0) * p), 2523.0 / 32.0);
}
float3 rec2020To709(float3 light) {
    return mul(float3x3(
         1.66049, -0.58764, -0.07285,
        -0.12455,  1.13290, -0.00835,
        -0.01815, -0.10058,  1.11873), light);
}
float3 srgbEncode(float3 rgb) {
    rgb = saturate(rgb);
    return lerp(12.92 * rgb, 1.055 * pow(rgb, 1.0 / 2.4) - 0.055, step(0.0031308, rgb));
}
float3 hdrToSdr(float3 pq) {
    float3 nits = pqToNits(pq);
    return srgbEncode(rec2020To709(nits) / (100.0 + dot(nits, float3(0.2627, 0.6780, 0.0593))));
}
// Store the SDR result at 203-nit reference white on the shared HDR10 surface.
// The inverse reads that result for another SDR effect, an SDR monitor or a clip.
static const float sdrWhiteNits = 203.0;
float3 srgbDecode(float3 rgb) {
    return lerp(rgb / 12.92, pow((rgb + 0.055) / 1.055, 2.4), step(0.04045, rgb));
}
float3 rec709To2020(float3 light) {
    return mul(float3x3(
        0.627404, 0.329283, 0.043313,
        0.069097, 0.919540, 0.011362,
        0.016391, 0.088013, 0.895595), light);
}
float3 sdrToPq(float3 rgb) {
    return nitsToPq(sdrWhiteNits * rec709To2020(srgbDecode(rgb)));
}
float3 storedSdr(float3 pq) {
    return srgbEncode(rec2020To709(pqToNits(pq)) / sdrWhiteNits);
}
float4 convert(Vertex vertex) : SV_Target {
    float2 uv = vertex.uv;
    if (options & 4) uv.y = 1 - uv.y;
    if (inputFormat == 8) return float4(storedSdr(image0.SampleLevel(pointSampler, uv, 0).rgb), 1);
    if (inputFormat == 7) return float4(hdrToSdr(image0.SampleLevel(pointSampler, uv, 0).rgb), 1);
    if (inputFormat == 0) return float4(image0.SampleLevel(pointSampler, uv, 0).rgb, 1);

    float luma;
    float2 chroma;
    if (inputFormat >= 4) {
        // P010 stores 10-bit codes in the high bits of each 16-bit component.
        float y = image0.SampleLevel(smoothSampler, uv, 0).r * (65535.0 / 64.0);
        float2 c = image1.SampleLevel(smoothSampler, uv, 0).rg * (65535.0 / 64.0) - 512.0;
        y = (options & 1) ? y / 1023.0 : (y - 64.0) / 876.0;
        c /= (options & 1) ? 1023.0 : 896.0;
        float3 chromaRgb = inputFormat == 5
            ? float3(1.5748 * c.y, -0.187324 * c.x - 0.468124 * c.y, 1.8556 * c.x)
            : float3(1.4746 * c.y, -0.164553 * c.x - 0.571353 * c.y, 1.8814 * c.x);
        float3 rgb = saturate(y + chromaRgb);
        if (inputFormat == 4) return float4(hdrToSdr(rgb), 1);
        return float4(rgb, 1);
    }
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
        center = saturate(center + (center - neighbors * 0.25) * (inputFormat / 100.0));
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

float4 neuralBlendSdrInHdr(Vertex vertex) : SV_Target {
    return float4(sdrToPq(neuralBlend(vertex).rgb), 1);
}
float4 sdrVsrInput(Vertex v) : SV_Target {
    float3 pq = image0.SampleLevel(smoothSampler, v.uv, 0).rgb;
    return float4(options == 1 ? storedSdr(pq) : hdrToSdr(pq), 1);
}
float4 sdrVsrOutput(Vertex v) : SV_Target {
    return float4(sdrToPq(image0.Load(int3(v.position.xy, 0)).rgb), 1);
}

// CUDA's D3D interop accepts RGBA8 carriers. Preserve the packed RGB10A2 bits exactly.
float4 packHdrVsr(Vertex v) : SV_Target {
    uint3 rgb = uint3(round(saturate(image0.SampleLevel(smoothSampler, v.uv, 0).rgb) * 1023));
    uint bits = rgb.r | (rgb.g << 10) | (rgb.b << 20) | (3u << 30);
    return float4(uint4(bits, bits >> 8, bits >> 16, bits >> 24) & 255) / 255.0;
}
float4 unpackHdrVsr(Vertex v) : SV_Target {
    uint4 bytes = uint4(round(image0.Load(int3(v.position.xy, 0)) * 255));
    uint bits = bytes.r | (bytes.g << 8) | (bytes.b << 16) | (bytes.a << 24);
    return float4(float3(uint3(bits, bits >> 10, bits >> 20) & 1023) / 1023.0, 1);
}

// Transfer the SDR model's luminance detail onto the original BT.2020 light.
float4 neuralBlendHdr(Vertex vertex) : SV_Target {
    float3 pq = image0.SampleLevel(pointSampler, vertex.uv, 0).rgb;
    float3 luma = float3(0.2126, 0.7152, 0.0722);
    float before = dot(image1.SampleLevel(smoothSampler, vertex.uv, 0).rgb, luma);
    float after = dot(motionField.SampleLevel(smoothSampler, vertex.uv, 0).rgb, luma);
    float3 nits = pqToNits(pq);
    float peak = max(nits.r, max(nits.g, nits.b));
    float weight = smoothstep(0, 2, peak) * (1 - smoothstep(400, 1000, peak));
    float stops = clamp(2.2 * log2((0.025 + after) / (0.025 + before)), -0.75, 0.75) * weight * (options * 0.01);
    if (abs(stops) < 0.0001) return float4(pq, 1);
    return float4(nitsToPq(nits * exp2(stops)), 1);
}

// Both sides use the same full-picture UV. Keep the divider inside the raw side.
float4 originalWipe(Vertex vertex) : SV_Target {
    bool vertical = (options & 3) < 2;
    uint axis = vertical ? uint(vertex.uv.x * size.x) : uint(vertex.uv.y * size.y);
    bool first = (options & 1) == 0;
    if ((axis < inputFormat) != first) discard;
    if (axis == (first ? inputFormat - 1 : inputFormat)) {
        float3 divider = float3(0.61,0.84,1);
        return float4((options & 12) != 0 ? sdrToPq(divider) : divider, 1);
    }
    float3 original = image0.SampleLevel(smoothSampler,vertex.uv,0).rgb;
    return float4((options & 8) != 0 ? sdrToPq(original) : original, 1);
}

float lumaAt(float3 rgb) {
    return dot(rgb, float3(0.2126, 0.7152, 0.0722));
}

float matchCost(float2 center, float2 shift) {
    float cost = 0;
    [unroll] for (int y = -6; y <= 6; y += 4) {
        [unroll] for (int x = -6; x <= 6; x += 4) {
            float2 p = center + float2(x, y);
            float3 a = image0.SampleLevel(pointSampler, (p - shift) / size, 0).rgb;
            float3 b = image1.SampleLevel(pointSampler, (p + shift) / size, 0).rgb;
            cost += lumaAt(abs(a - b));
        }
    }
    return cost * (1.0 / 16) + dot(abs(shift), float2(0.0008, 0.0008));
}

float4 estimate(Vertex vertex) : SV_Target {
    bool predicting = inputFormat != 0;
    float tileSize = predicting ? 20.0 : 16.0;
    float2 center = min((floor(vertex.position.xy) + 0.5) * tileSize, size - 1);
    float2 hint = float2(int(inputFormat << 24) >> 24, int(inputFormat << 16) >> 24);
    float2 best = 0;
    float score = matchCost(center, best);
    if (any(hint != 0)) {
        // Coherent camera motion can break ties on low-detail tiles. Keep
        // zero motion when the hint makes the actual match worse.
        float hinted = matchCost(center, hint) - dot(abs(hint), float2(0.0008, 0.0008));
        if (hinted <= score + 0.001) {
            best = hint;
            score = hinted;
        }
    }
    if (score < 0.006) return float4(best, score, 1);
    float coarseStep = options == 0 ? 3 : (options == 1 ? 5 : 8);
    if (predicting) coarseStep = options == 0 ? 3 : (options == 1 ? 4 : 6);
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
    if (predicting) {
        float2 refined = best;
        [loop] for (int ry = -1; ry <= 1; ++ry) {
            [loop] for (int rx = -1; rx <= 1; ++rx) {
                float2 candidate = refined + float2(rx, ry);
                float candidateScore = matchCost(center, candidate);
                if (candidateScore < score) {
                    best = candidate;
                    score = candidateScore;
                }
            }
        }
    }
    return float4(best, score, 1);
}

float4 synthesize(Vertex vertex) : SV_Target {
    float t = asfloat(inputFormat);
    float tileSize = t > 1.0 ? 20.0 : 16.0;
    float2 grid = ceil(size / 16);
    float2 cell = min(vertex.position.xy / tileSize, ceil(size / tileSize) - 0.5);
    float3 flow = motionField.SampleLevel(smoothSampler, cell / grid, 0).xyz;
    float2 shift = flow.xy / size;
    if (t > 1.0) {
        float2 border = min(vertex.uv, 1.0 - vertex.uv);
        float2 displacement = 2.0 * shift * (t - 1.0) * asfloat(options);
        float2 fade = smoothstep(0.0, max(0.025, 3.0 * abs(displacement)), border);
        float2 currentUv = saturate(vertex.uv - displacement * min(fade.x, fade.y));
        float3 original = image1.SampleLevel(smoothSampler, vertex.uv, 0).rgb;
        float3 predicted = image1.SampleLevel(smoothSampler, currentUv, 0).rgb;
        float3 history = image0.SampleLevel(smoothSampler, saturate(currentUv - 2.0 * shift), 0).rgb;
        float error = max(flow.z, lumaAt(abs(predicted - history)));
        return float4(lerp(original, predicted, 1.0 - smoothstep(0.04, 0.16, error)), 1);
    }
    float3 previous = image0.SampleLevel(smoothSampler, vertex.uv - shift * (2 * t), 0).rgb;
    float3 current = image1.SampleLevel(smoothSampler, vertex.uv + shift * (2 * (1 - t)), 0).rgb;
    // Equal-brightness colors can belong to different objects. Take the
    // absolute channel errors before weighting so red and green cannot cancel.
    float disagreement = lumaAt(abs(previous - current));
    float confidence = 1 - smoothstep(0.07, 0.21, max(disagreement, flow.z));
    float3 anchor = t < 0.5 ? image0.SampleLevel(smoothSampler, vertex.uv, 0).rgb
                            : image1.SampleLevel(smoothSampler, vertex.uv, 0).rgb;
    return float4(lerp(anchor, lerp(previous, current, t), confidence), 1);
}

// Blended double edges resemble the same mixture of two endpoint colors over a
// small patch. A genuinely translated edge usually disagrees with that mixture.
float3 colorAt(Texture2D<float4> tex, float2 uv) {
    return tex.SampleLevel(smoothSampler, uv, 0).rgb;
}
float channelMax(float3 c) { return max(c.r, max(c.g, c.b)); }
float4 suppressGhost(Vertex v) : SV_Target {
    float2 uv = v.uv;
    float3 result = colorAt(image0, uv);
    float3 a = colorAt(image1, uv);
    float3 b = colorAt(motionField, uv);
    float3 delta = b - a;
    float span = channelMax(abs(delta));
    [branch] if (span < 0.075) return float4(result, 1);
    float mixAtPixel = saturate(dot(result - a, delta) / max(dot(delta, delta), 1e-6));
    float interior = smoothstep(0.08, 0.22, min(mixAtPixel, 1.0 - mixAtPixel));
    [branch] if (interior <= 0) return float4(result, 1);
    float error = channelMax(abs(result - lerp(a, b, mixAtPixel)));
    float edge = 0;
    [unroll] for (int i = 0; i < 4; ++i) {
        float2 dir = i == 0 ? float2(1,0) : i == 1 ? float2(0,1) :
                     i == 2 ? float2(-1,0) : float2(0,-1);
        float2 p = uv + dir * 2.0 / size;
        float3 aa = colorAt(image1, p);
        float3 bb = colorAt(motionField, p);
        float3 predicted = colorAt(image0, p);
        error = max(error, channelMax(abs(predicted - lerp(aa, bb, mixAtPixel))));
        edge = max(edge, max(channelMax(abs(aa - a)), channelMax(abs(bb - b))));
    }
    float likelyGhost = interior * smoothstep(0.075, 0.18, span)
        * smoothstep(0.035, 0.12, edge)
        * (1 - smoothstep(0.025, 0.11, error / max(span, 0.20)));
    float3 nearer = asfloat(inputFormat) < 0.5 ? a : b;
    return float4(lerp(result, nearer, likelyGhost * (options / 100.0)), 1);
}

float2 exportMotion(Vertex vertex) : SV_Target {
    float2 grid = ceil(size / 16);
    return -2 * motionField.SampleLevel(smoothSampler, vertex.position.xy / (grid * 16), 0).xy;
}
