#version 460

// Adapted from:
// Physically Based Rendering
// Copyright (c) 2017-2018 Michał Siejak
// MIT Licensed

// https://github.com/KhronosGroup/GLTF-Sample-Viewer
// https://learnopengl.com/PBR/IBL/Diffuse-irradiance
// https://github.com/google/filament
// https://github.com/SaschaWillems/vulkan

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

// Sample point on a hemisphere.
// See: "Physically Based Rendering" 2nd ed., section 13.6.1.
vec3 sampleHemisphereCosine(vec2 pos)
{
	const float theta = asin(sqrt(pos.x));
	const float phi = TwoPI * pos.y;

    // Cosine-weighted
	return vec3(cos(phi) * sin(theta), sin(theta) * sin(phi), cos(theta));
}

vec3 sampleHemisphereUniform(vec2 pos)
{
	const float phi = TwoPI * pos.y;

    // Uniform
	const float u1p = sqrt(max(0.0, 1.0 - pos.x * pos.x));
	return vec3(cos(phi) * u1p, sin(phi) * u1p, pos.x);
}

// Calculate normalized sampling direction vector based on current fragment coordinates (gl_GlobalInvocationID.xyz).
// This is essentially "inverse-sampling": we reconstruct what the sampling vector would be if we wanted it to "hit"
// this particular fragment in a cubemap.
// See: OpenGL core profile specs, section 8.13.
vec3 getSamplingVector()
{
    vec2 st = (vec2(gl_GlobalInvocationID.xy) + vec2(0.5)) / vec2(imageSize(outputTexture));
    vec2 uv = 2.0 * vec2(st.x, 1.0 - st.y) - vec2(1.0);

    vec3 ret;
    // Sadly 'switch' doesn't seem to work, at least on NVIDIA.
    if(gl_GlobalInvocationID.z == 0)      ret = vec3(1.0,  uv.y, -uv.x);
    else if(gl_GlobalInvocationID.z == 1) ret = vec3(-1.0, uv.y,  uv.x);
    else if(gl_GlobalInvocationID.z == 2) ret = vec3(uv.x, 1.0, -uv.y);
    else if(gl_GlobalInvocationID.z == 3) ret = vec3(uv.x, -1.0, uv.y);
    else if(gl_GlobalInvocationID.z == 4) ret = vec3(uv.x, uv.y, 1.0);
    else if(gl_GlobalInvocationID.z == 5) ret = vec3(-uv.x, uv.y, -1.0);
    return normalize(ret);
}

mat3 getNormalMat(vec3 normal) {
  vec3 someVec = vec3(1.0, 0.0, 0.0);
  float dd = dot(someVec, normal);
  float normalSomeVecDiffers = step(1e-6, 1.0 - abs(dd));
  vec3 tangent = normalize(mix(vec3(0.0, 1.0, 0.0), cross(someVec, normal), normalSomeVecDiffers));
  vec3 bitangent = cross(normal, tangent);
  return mat3(tangent, bitangent, normal);
}

void main(void) {
    vec3 normal = getSamplingVector();

	mat3 normalMat = getNormalMat(normal);

	// Monte Carlo integration of hemispherical irradiance.
	vec3 irradiance = vec3(0);
	for(uint i = 0u; i < NumSamples; i++) {
		vec2 samplePos = sampleHammersley(i, InvNumSamples);
		vec3 hemisphereDir = sampleHemisphereCosine(samplePos);
		vec3 worldSpaceDir = normalMat * hemisphereDir;

		irradiance += textureLod(samplerCube(envMap, samplerLinear), worldSpaceDir, 0).rgb;
	}
	irradiance /= vec3(NumSamples);

	imageStore(outputTexture, ivec3(gl_GlobalInvocationID), vec4(irradiance, 1.0));
}
