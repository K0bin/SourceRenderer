#ifndef UTIL_H
#define UTIL_H

#include "consts.inc.glsl"

float inverseLerp(float a, float b, float v) {
    return clamp((v - a) / (b - a), 0.0, 1.0);
}
vec3 inverseLerp(vec3 a, vec3 b, vec3 v) {
    return clamp((v - a) / (b - a), 0.0, 1.0);
}

float maxComponent(vec3 v) {
    return max(max(v.x, v.y), v.z);
}

float minComponent(vec3 v) {
    return min(min(v.x, v.y), v.z);
}

int maxComponent(ivec3 v) {
    return max(max(v.x, v.y), v.z);
}

int minComponent(ivec3 v) {
    return min(min(v.x, v.y), v.z);
}

uint maxComponent(uvec3 v) {
    return max(max(v.x, v.y), v.z);
}

uint minComponent(uvec3 v) {
    return min(min(v.x, v.y), v.z);
}


uint pcgpRandom(inout uint state) {
    state = state * 747796405u + 2891336453u;
    uint result = ((state >> ((state >> 28) + 4u)) ^ state) * 277803737u;
    result = (result >> 22) ^ result;
    return result;
}

// Returns a random value in range [0, 1)
float pcgpRandomF(inout uint state) {
    return float(pcgpRandom(state)) / 4294967296.0; // 2^32
}

// https://blog.demofox.org/2022/01/01/interleaved-gradient-noise-a-different-kind-of-low-discrepancy-sequence/
float ignRandomF(int x, int y) {
    return mod(52.9829189 * mod(0.06711056 * float(x) + 0.00583715 * float(y), 1.0), 1.0);
}

vec2 pcgRandomPointInCircle(inout uint rngState) {
    float angle = 2.0 * PI * pcgpRandomF(rngState);
    vec2 pointInCircle = vec2(cos(angle), sin(angle));
    return pointInCircle * sqrt(pcgpRandomF(rngState));
}

float halton(uint base, uint index) {
    float result = 0;
    float digitWeight = 1;
    while (index > 0u) {
        digitWeight = digitWeight / float(base);
        uint nominator = index % base;
        result += float(nominator) * digitWeight;
        index = index / base;
    }
    return result;
}

mat4 scalingMat(vec3 s) {
    return mat4(
            s.x, 0.0, 0.0, 0.0,
            0.0, s.y, 0.0, 0.0,
            0.0, 0.0, s.z, 0.0,
            0.0, 0.0, 0.0, 1.0
    );
}

mat4 translationMat(vec3 t) {
    return mat4(
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            t.x, t.y, t.z, 1.0
    );
}

float linearizeDepth(float d, float zNear, float zFar) {
  //equivalent to: return 2.0 * zFar * zNear / (zNear + zFar - (2.0 * d - 1.0) * (zFar - zNear));
  return zNear * zFar / (zFar + d * (zNear - zFar));
}

vec3 worldSpacePosition(vec2 uv, float depth, mat4 invViewProj) {
  vec4 clipSpacePosition = vec4(uv * 2.0 - 1.0, depth, 1.0);
  vec4 worldSpacePosTemp = invViewProj * clipSpacePosition;
  worldSpacePosTemp.y = -worldSpacePosTemp.y;
  return worldSpacePosTemp.xyz / worldSpacePosTemp.w;
}

vec3 viewSpacePosition(vec2 uv, float depth, mat4 invProj) {
  // this is counter intuitive
  // but the actual math is the same, except that
  // we don't use the inverted view & projection matrix
  // but just inverted view instead.
  return worldSpacePosition(uv, depth, invProj);
}

vec3 worldSpaceNormalToViewSpace(vec3 worldSpaceNormal, mat4 view) {
  vec3 viewSpaceNormal = (transpose(inverse(view)) * vec4(worldSpaceNormal, 0.0)).xyz;
  return viewSpaceNormal;
}

vec4 linearToSRGB(vec4 color) {
    vec4 higher = 1.055 * pow(color, vec4(1.0 / 2.4)) - 0.055;
    vec4 lower  = color * 12.92;
    return mix(lower, higher, vec4(greaterThan(color, vec4(0.0031308))));
}
vec3 linearToSRGB(vec3 color) {
    return linearToSRGB(vec4(color, 1.0)).xyz;
}

vec4 srgbToLinear(vec4 srgb) {
    bvec4 cutoff = lessThanEqual(srgb, vec4(0.04045));
    vec4 higher = pow((srgb + vec4(0.055)) / vec4(1.055), vec4(2.4));
    vec4 lower = srgb / vec4(12.92);
    return mix(higher, lower, cutoff);
}
vec3 srgbToLinear(vec3 srgb) {
    return srgbToLinear(vec4(srgb, 1.0)).xyz;
}

uvec2 uvToTexelPos(vec2 uv, uvec2 size) {
    return uvec2(uv * vec2(size));
}

vec2 snapToTexel(vec2 uv, uvec2 size) {
    return (vec2(uvToTexelPos(uv, size)) + 0.5) / vec2(size);
}

vec2 sampleHammersley(uint i, float invSamples) {
    float invMaxU32 = 2.3283064365386963e-10; // 1/2^32
    return vec2(float(i) * invSamples, float(bitfieldReverse(i)) * invMaxU32);
}

// Calculate normalized sampling direction vector based on current fragment coordinates (gl_GlobalInvocationID.xyz).
// This is essentially "inverse-sampling": we reconstruct what the sampling vector would be if we wanted it to "hit"
// this particular fragment in a cubemap.
// See: OpenGL core profile specs, section 8.13.
//
// UV needs to be in the range 0-1
vec3 cubemapSamplingVector(vec2 uv, uint slice) {
    vec2 uv2 = 2.0 * vec2(uv.x, uv.y) - vec2(1.0);

    vec3 ret;
    switch (slice) {
        case 0u: ret = vec3( 1.0, -uv2.y, -uv2.x); break;
        case 1u: ret = vec3(-1.0, -uv2.y,  uv2.x); break;
        case 2u: ret = vec3(uv2.x,  1.0,  uv2.y); break;
        case 3u: ret = vec3(uv2.x, -1.0, -uv2.y); break;
        case 4u: ret = vec3( uv2.x, -uv2.y,  1.0); break;
        case 5u: ret = vec3(-uv2.x, -uv2.y, -1.0); break;
    }
    return normalize(ret);
}

mat3 getNormalMat(vec3 normal) {
    vec3 helper = abs(normal.x) < 0.9 ? vec3(1.0, 0.0, 0.0) : vec3(0.0, 1.0, 0.0);
    vec3 tangent = normalize(cross(helper, normal));
    vec3 bitangent = cross(normal, tangent);
    return mat3(tangent, bitangent, normal);
}

#ifdef FS
vec3 reconstructNormalFS(vec2 uv, float depth, mat4 invViewProj) {
  vec3 position = worldSpacePosition(uv, depth, invViewProj);
  return normalize(cross(dFdx(position), dFdy(position)));
}

vec3 reconstructViewSpaceNormalFS(vec2 uv, float depth, mat4 invProj) {
  vec3 position = viewSpacePosition(uv, depth, invProj);
  return normalize(cross(dFdx(position), dFdy(position)));
}

vec2 unjitterTextureUv(vec2 uv, vec2 jitterPx) {
  return uv - vec2(
    -dFdxFine(uv.x) * jitterPx.x,
    dFdyFine(uv.y) * jitterPx.y
  );
}
#endif

#ifdef CS
// TODO: https://wickedengine.net/2019/09/22/improved-normal-reconstruction-from-depth/
vec3 reconstructNormalCS(texture2D depth, sampler depthSampler, vec2 uv, uvec2 depthSize, mat4 invViewProj) {
    vec2 depthTexelSize = 1.0 / depthSize;
    vec2 uv0 = uv;
    vec2 uv1 = uv + vec2(1.0, 0.0) * depthTexelSize;
    vec2 uv2 = uv + vec2(0.0, 1.0) * depthTexelSize;
    float depth0 = textureLod(sampler2D(depth, depthSampler), uv0, 0).x;
    float depth1 = textureLod(sampler2D(depth, depthSampler), uv1, 0).x;
    float depth2 = textureLod(sampler2D(depth, depthSampler), uv2, 0).x;

    vec3 pos0 = worldSpacePosition(uv0, depth0, invViewProj);
    vec3 pos1 = worldSpacePosition(uv1, depth1, invViewProj);
    vec3 pos2 = worldSpacePosition(uv2, depth2, invViewProj);
    return normalize(cross(pos1 - pos0, pos2 - pos0));
}

vec3 reconstructNormalCS(texture2D depth, sampler depthSampler, vec2 uv, mat4 invViewProj) {
    uvec2 depthSize = uvec2(textureSize(sampler2D(depth, depthSampler), 0));
    return reconstructNormalCS(depth, depthSampler, uv, depthSize, invViewProj);
}

vec3 reconstructNormalCS(texture2D depth, sampler depthSampler, uvec2 texelPos, uvec2 depthSize, mat4 invViewProj) {
    uvec2 texelPos1 = texelPos + uvec2(1u, 0u);
    uvec2 texelPos2 = texelPos + uvec2(0u, 1u);
    float depth0 = texelFetch(sampler2D(depth, depthSampler), ivec2(texelPos),  0).x;
    float depth1 = texelFetch(sampler2D(depth, depthSampler), ivec2(texelPos1), 0).x;
    float depth2 = texelFetch(sampler2D(depth, depthSampler), ivec2(texelPos2), 0).x;

    vec3 pos0 = worldSpacePosition(vec2(texelPos) / vec2(depthSize),  depth0, invViewProj);
    vec3 pos1 = worldSpacePosition(vec2(texelPos1) / vec2(depthSize), depth1, invViewProj);
    vec3 pos2 = worldSpacePosition(vec2(texelPos2) / vec2(depthSize), depth2, invViewProj);
    return normalize(cross(pos1 - pos0, pos2 - pos0));
}

vec3 reconstructNormalCS(texture2D depth, sampler depthSampler, uvec2 texelPos, mat4 invViewProj) {
    uvec2 depthSize = uvec2(textureSize(sampler2D(depth, depthSampler), 0));
    return reconstructNormalCS(depth, depthSampler, texelPos, depthSize, invViewProj);
}

vec3 reconstructViewSpaceNormalCS(texture2D depth, sampler depthSampler, vec2 uv, mat4 invProj) {
  // same idea as viewSpacePosition
  return reconstructNormalCS(depth, depthSampler, uv, invProj);
}

vec3 reconstructViewSpaceNormalCS(texture2D depth, sampler depthSampler, uvec2 texelPos, mat4 invProj) {
    // same idea as viewSpacePosition
    return reconstructNormalCS(depth, depthSampler, texelPos, invProj);
}
#endif

float luminance(vec3 rgb) {
  return 0.2126 * rgb.r + 0.7152 * rgb.g + 0.0722 * rgb.b;
}

#endif
