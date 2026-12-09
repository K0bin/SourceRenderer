#version 460

#extension GL_GOOGLE_include_directive : enable
#extension GL_EXT_nonuniform_qualifier : enable
#extension GL_KHR_shader_subgroup_vote : enable
#extension GL_KHR_shader_subgroup_arithmetic : enable

#ifdef DEBUG
#extension GL_EXT_debug_printf : enable
#endif

layout(local_size_x = 8,
       local_size_y = 8,
       local_size_z = 1) in;

#define CS
#include "descriptor_sets.inc.glsl"
#include "util.inc.glsl"
#include "frame_set_common.inc.glsl"
#include "pbr.inc.glsl"

layout(push_constant, std430) uniform Params {
    float roughness;
};

layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 0) uniform textureCube envMap;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 1, rgba16f) uniform coherent writeonly imageCube outputTexture;

// Sample i-th point from Hammersley point set of NumSamples points total.
//const uint NumSamples = 4096;
const uint NumSamples = 128;
const float InvNumSamples = 1.0 / float(NumSamples);

void main(void) {
    uvec2 imgSize = imageSize(outputTexture);
    vec2 uv = (vec2(gl_GlobalInvocationID.xy) + vec2(0.5)) / vec2(imgSize);
    vec3 normal = cubemapSamplingVector(uv, gl_GlobalInvocationID.z);

    uvec2 srcTexSize = textureSize(samplerCube(envMap, samplerLinear), 0);

    vec3 view = normal; // approximation for precomputing
    // Real Shading in Unreal Engine 4 (2013 Siggraph Epic Games)

	mat3 normalMat = getNormalMat(normal);

	// Monte Carlo integration of hemispherical irradiance.
	vec3 radiance = vec3(0);
	float totalWeight = 0.0;
	for(uint i = 0u; i < NumSamples; ++i) {
		vec2 samplePos  = sampleHammersley(i, InvNumSamples);
		vec3 halfwayLocal = sampleDirGGX(samplePos, roughness);
		vec3 halfway = normalMat * halfwayLocal;
		vec3 lightDir = 2.0 * dot(view, halfway) * halfway - view;
        float normalDotLight = clamp(dot(normal, lightDir), 0.0, 1.0);
        float lod = computeEnvMapLod(distributionGGX(normal, halfway, roughness), srcTexSize.x, NumSamples);
        if (normalDotLight > 0.0) {
            radiance += normalDotLight * textureLod(samplerCube(envMap, samplerLinear), lightDir, lod).rgb;
		    totalWeight += normalDotLight;
        }
	}
    radiance /= totalWeight;

    if (gl_GlobalInvocationID.x < imgSize.x && gl_GlobalInvocationID.y < imgSize.y) {
	    imageStore(outputTexture, ivec3(gl_GlobalInvocationID), vec4(radiance, 1.0));
	}
}
