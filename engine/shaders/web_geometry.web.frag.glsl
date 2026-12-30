#version 450
#extension GL_ARB_separate_shader_objects : enable
#extension GL_GOOGLE_include_directive : enable
#extension GL_EXT_scalar_block_layout : enable

#include "descriptor_sets.inc.glsl"
#include "frame_set_common.inc.glsl"
#include "util.inc.glsl"
#include "pbr.inc.glsl"

layout(location = 0) in vec3 in_worldPosition;
layout(location = 1) in vec3 in_normal;
layout(location = 2) in vec2 in_uv;
layout(location = 3) in vec2 in_lightmap_uv;

layout(location = 0) out vec4 out_color;

layout(set = DESCRIPTOR_SET_FREQUENT, binding = 0) uniform texture2D albedoTexture;
layout(set = DESCRIPTOR_SET_FREQUENT, binding = 1) uniform texture2D occlusionRoughnessMetalnessTexture;

// Can't use push consts because WebGPU immediates aren't widely supported.
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 1, std140) uniform PushConstsUBO {
    vec3 materialF0;
    uint materialAlbedoColor;
    float roughnessFactor;
    float metalnessFactor;
};

void main(void) {
    vec4 albedoAndAlpha = texture(sampler2D(albedoTexture, samplerLinear), in_uv);
    vec3 albedo = albedoAndAlpha.xyz;

    vec4 occlusionRoughnessMetalness = texture(sampler2D(occlusionRoughnessMetalnessTexture, samplerLinear), in_uv);
    float occlusion = occlusionRoughnessMetalness.r;
    float roughness = occlusionRoughnessMetalness.g * roughnessFactor;
    float metalness = occlusionRoughnessMetalness.b * metalnessFactor;

    vec3 f0 = mix(materialF0, albedo, metalness);

    vec3 radiance = vec3(0.0);

    vec3 lightDir = normalize(-vec3(0.1, 1.0, 0.3));
    vec3 viewDir = normalize(camera.position.xyz - in_worldPosition);
    vec3 lightPower = vec3(5.0);
    vec3 normal = in_normal;
    radiance += pbr(lightDir, viewDir, normal.xyz, f0, albedo, lightPower, roughness, metalness, true);

    out_color = vec4(radiance, 1.0);
    //out_color = vec4(albedo, 1.0);
    //out_color = vec4(normal * 0.5 + 0.5, 1.0);
    //out_color = vec4(roughness, metalness, 0.0, 1.0);
}
