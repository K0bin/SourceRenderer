#version 450
#extension GL_GOOGLE_include_directive : enable
// #extension GL_EXT_debug_printf : enable

layout(local_size_x = 8, local_size_y = 8, local_size_z = 1) in;

#define CS
#include "descriptor_sets.inc.glsl"
#include "camera.inc.glsl"
#include "frame_set_common.inc.glsl"
#include "util.inc.glsl"

#ifdef VBAO_VISIBILITY_ONLY
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 0, r16f) uniform writeonly image2D outputTexture;
#else
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 0, rgba16f) uniform writeonly image2D outputTexture;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 2) uniform texture2D shadedColor;
#endif
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 1) uniform texture2D depthMap;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 3) uniform texture2D viewSpaceNormals;

// Adapted from https://cybereality.com/screen-space-indirect-lighting-with-visibility-bitmask-improvement-to-gtao-ssao-real-time-ambient-occlusion-algorithm-glsl-shader-implementation/
// Which is adapted from "Screen Space Indirect Lighting with Visibility Bitmask" by Olivier Therrien, et al.
// https://cdrinmatane.github.io/posts/cgspotlight-slides/
// https://cdrinmatane.github.io/posts/ssaovb-code/
// https://github.com/GameTechDev/XeGTAO#sample-distribution
// https://github.com/bevyengine/bevy/blob/main/crates/bevy_pbr/src/ssao/ssao.wesl

layout(push_constant, std430) uniform SSAOKernel {
    uint sampleCount;
    float sampleRadius;
    uint sliceCount;
    float hitThickness;
};

// https://blog.demofox.org/2022/01/01/interleaved-gradient-noise-a-different-kind-of-low-discrepancy-sequence/
float randf(int x, int y) {
    return mod(52.9829189 * mod(0.06711056 * float(x) + 0.00583715 * float(y), 1.0), 1.0);
}

// https://cdrinmatane.github.io/posts/ssaovb-code/
const uint sectorCount = 32u;
uint updateSectors(float minHorizon, float maxHorizon) {
    uint startBit = min(uint(minHorizon * float(sectorCount)), 31u);
    uint horizonAngle = uint(ceil((maxHorizon - minHorizon) * float(sectorCount)));
    uint angleBit = horizonAngle > 0u ? uint(0xFFFFFFFFu >> (sectorCount - horizonAngle)) : 0u;
    return angleBit << startBit;
}

uint horizonLoop(bool forward, vec2 rayOrigin, vec2 rayDir, vec3 viewSpacePos, vec3 viewSpaceNormal, vec3 revViewDir, float jitter, float n, uint occlusion, uvec2 depthMapSize, out vec3 lightingOut) {
    float sideDir = 1.0 - float(!forward) * 2.0;
    vec3 lighting = vec3(0.0);

    for (uint currentSample = 0u; currentSample < sampleCount; currentSample++) {
        float sampleNoise = fract(jitter + float(currentSample) * 0.6180339887498948482);
        // currentSample + 1u because we never want to sample the origin itself.
        float t = (float(currentSample + 1u) + sampleNoise) / float(sampleCount + 1u);

        vec2 sampleUV = rayOrigin + t * rayDir * sideDir;
        // Avoid hitting the edges
        sampleUV = max(2.5 / vec2(depthMapSize), sampleUV);
        sampleUV = min(1.0 - 2.5 / vec2(depthMapSize), sampleUV);

        sampleUV = snapToTexel(sampleUV, depthMapSize);

        float sampleDepth = textureLod(sampler2D(depthMap, samplerNearest), sampleUV, 0).x;
        vec3 sampleViewSpacePosition = viewSpacePosition(sampleUV, sampleDepth, camera.invProj);
        vec3 sampleDistance = sampleViewSpacePosition - viewSpacePos;
        float sampleLength = max(length(sampleDistance), 1e-5);
        vec3 sampleDistanceNormalized = sampleDistance / sampleLength;
        vec3 sampleDistanceBackface = sampleDistance - revViewDir * hitThickness;

        vec2 frontBackHorizon;
        frontBackHorizon = vec2(
            dot(sampleDistanceNormalized, revViewDir),
            dot(normalize(sampleDistanceBackface), revViewDir)
        );

        frontBackHorizon = acos(clamp(frontBackHorizon, -1.0, 1.0));
        frontBackHorizon = clamp(
            (sideDir * -frontBackHorizon - n + HalfPI) / PI,
            0.0, 1.0
        );

        // TODO: Could add a toggle to use GTAO instead. It's 95% the same code.

        uint indirect = updateSectors(
            min(frontBackHorizon.x, frontBackHorizon.y),
            max(frontBackHorizon.x, frontBackHorizon.y)
        );

        #ifndef VBAO_VISIBILITY_ONLY
        vec3 sampleNormal = textureLod(sampler2D(viewSpaceNormals, samplerNearest), sampleUV, 0).xyz;
        vec3 sampleLight = textureLod(sampler2D(shadedColor, samplerLinear), sampleUV, 0).rgb;
        lighting += (float(bitCount(indirect & ~occlusion)) / float(sectorCount)) * sampleLight
            * clamp(dot(viewSpaceNormal, sampleDistanceNormalized), 0.0, 1.0)
            * clamp(dot(sampleNormal, -sampleDistanceNormalized), 0.0, 1.0);
        #endif

        occlusion |= indirect;
    }

    lightingOut = lighting;
    return occlusion;
}

// get indirect lighting and ambient occlusion
vec4 getVisibility() {
    vec2 fragUV = (vec2(gl_GlobalInvocationID.xy) + vec2(0.5)) / vec2(imageSize(outputTexture));
    uvec2 depthMapSize = uvec2(textureSize(sampler2D(depthMap, samplerNearest), 0));

    fragUV = snapToTexel(fragUV, depthMapSize);

    float visibility = 0.0;
    vec3 lighting = vec3(0.0);
    float depth = textureLod(sampler2D(depthMap, samplerNearest), fragUV, 0).x;
    vec3 position = viewSpacePosition(fragUV, depth, camera.invProj);
    vec3 revViewDir = normalize(-position); // view vector, surface -> camera
    vec3 normal = textureLod(sampler2D(viewSpaceNormals, samplerNearest), fragUV, 0).xyz;

    // 180° / slice count. We check both sides to avoid recomputing a bunch of stuff, so we only need 180° instead of 360°
    float sliceRotation = PI / float(sliceCount);

    vec2 sampleScale = (0.5 * sampleRadius * vec2(camera.proj[0][0], camera.proj[1][1])) / position.z;
    // Make sure we don't sample the pixel itself
    sampleScale = max(vec2(float(sampleCount + 1u)) / vec2(depthMapSize), sampleScale);

    float noise = randf(int(gl_GlobalInvocationID.x), int(gl_GlobalInvocationID.y));

    // We create a circle orthogonal to our view vector (fragment -> camera direction) on our frag position.
    // Turn it into slices. Each slice is a ray outwards.
    // We build a plane on that ray. (view vector x ray)

    for (uint slice = 0u; slice < sliceCount; slice++) {
        float sliceNoise = fract(noise + float(slice) * 0.6180339887498948482);

        float phi = sliceRotation * (float(slice) + sliceNoise);
        vec2 omega = vec2(cos(phi), sin(phi));
        vec3 direction = vec3(omega.x, omega.y, 0.0);
        vec3 slicePlaneNormal = normalize(cross(direction, revViewDir));
        vec3 projNormal = normalize(normal - slicePlaneNormal * dot(normal, slicePlaneNormal)); // project pixel normal onto slice plane

        vec3 orthoDirection = direction - revViewDir * dot(direction, revViewDir);
        float signN = sign(dot(orthoDirection, projNormal));
        float cosN = clamp(dot(projNormal, revViewDir), 0.0, 1.0);
        float n = -signN * acos(cosN);

        vec2 rayDir = sampleScale * vec2(omega.x, -omega.y);

        vec3 lightingForward;
        vec3 lightingBackward;
        uint occlusion = 0u;
        occlusion |= horizonLoop(true, fragUV, rayDir, position, normal, revViewDir, sliceNoise, n, occlusion, depthMapSize, lightingForward);
        occlusion |= horizonLoop(false, fragUV, rayDir, position, normal, revViewDir, sliceNoise, n, occlusion, depthMapSize, lightingBackward);
        lighting += lightingForward;
        lighting += lightingBackward;

        // The bitfield now spans the whole hemisphere around the normal, so divide by all sectors
        visibility += clamp(1.0 - float(bitCount(occlusion)) / float(sectorCount), 0.0, 1.0);
    }

    visibility /= float(sliceCount);
    lighting /= float(sliceCount); // 2 marching directions per slice

    return vec4(lighting, visibility);
}

void main() {
    vec4 color = getVisibility();
    #ifdef VBAO_VISIBILITY_ONLY
    color.r = color.a;
    #endif
    imageStore(outputTexture, ivec2(gl_GlobalInvocationID.xy), color);
}
