#version 460

#extension GL_GOOGLE_include_directive : enable
#extension GL_EXT_ray_query : enable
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
#include "morton_code.inc.glsl"

layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 0) uniform textureCube envMap;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 1, rgba16f) uniform coherent writeonly imageCube outputTexture;

// Sample i-th point from Hammersley point set of NumSamples points total.
const uint NumSamples = 8u * 1024u;
const float InvNumSamples = 1.0 / float(NumSamples);

void main(void) {
    uvec2 imgSize = imageSize(outputTexture);
    vec2 uv = (vec2(gl_GlobalInvocationID.xy) + vec2(0.5)) / vec2(imgSize);
    vec3 normal = cubemapSamplingVector(uv, gl_GlobalInvocationID.z);

    uvec2 srcTexSize = textureSize(samplerCube(envMap, samplerLinear), 0);

	mat3 normalMat = getNormalMat(normal);

	// Monte Carlo integration of hemispherical irradiance.
	vec3 irradiance = vec3(0);
	for(uint i = 0u; i < NumSamples; i++) {
		vec2 samplePos = sampleHammersley(i, InvNumSamples);
		vec3 hemisphereDir = sampleDirCosine(samplePos);
		vec3 worldSpaceDir = normalMat * hemisphereDir;

        float lod = computeEnvMapLod(sqrt(1.0 - samplePos.y) / PI, srcTexSize.x, NumSamples);
		irradiance += textureLod(samplerCube(envMap, samplerLinear), worldSpaceDir, lod).rgb;
	}
    irradiance /= NumSamples;

    if (gl_GlobalInvocationID.x < imgSize.x && gl_GlobalInvocationID.y < imgSize.y) {
        imageStore(outputTexture, ivec3(gl_GlobalInvocationID), vec4(irradiance, 1.0));
    }
}
