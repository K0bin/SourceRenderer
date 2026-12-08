#ifndef PBR_H
#define PBR_H

#include "consts.inc.glsl"

// References:
// https://github.com/KhronosGroup/GLTF-Sample-Viewer
// https://learnopengl.com/PBR/IBL/Diffuse-irradiance
// https://github.com/google/filament
// https://github.com/SaschaWillems/vulkan
// https://blog.selfshadow.com/publications/s2013-shading-course/karis/s2013_pbs_epic_notes_v2.pdf
//
// Physically Based Rendering
// Copyright (c) 2017-2018 Michał Siejak
// MIT Licensed

vec3 pbr(vec3 lightDir, vec3 viewDir, vec3 normal, vec3 f0, vec3 albedo, vec3 radiance, float roughness, float metalness, bool direct);
float distributionGGX(vec3 normal, vec3 halfway, float roughness);
float geometrySchlickGGX(float nDotV, float roughness, bool direct);
float geometrySmith(vec3 normal, vec3 viewDir, vec3 lightDir, float k, bool direct);
vec3 fresnelSchlick(float cosTheta, vec3 f0);
vec3 sampleGGXReflection(vec3 i, vec2 alpha, vec2 rand);
float ggxReflectionPDF (vec3 i, vec3 o, vec2 alpha);

// lightDir = Direction from the fragment to the light (-reverse light ray)
// viewDir = Direction from the fragment to the camera
vec3 pbr(vec3 lightDir, vec3 viewDir, vec3 normal, vec3 f0, vec3 albedo, vec3 radiance, float roughness, float metalness, bool direct) {    
  vec3 halfway = normalize(viewDir + lightDir);

  float ndf = distributionGGX(normal, halfway, roughness);
  float g = geometrySmith(normal, viewDir, lightDir, roughness, direct);
  vec3 f = fresnelSchlick(max(dot(halfway, viewDir), 0.0), f0);

  vec3 kS = f;
  vec3 kD = vec3(1.0) - kS;
  kD *= 1.0 - metalness;

  vec3 specular = (ndf * g * f) / (4.0 * max(dot(normal, viewDir), 0.0) * max(dot(normal, lightDir), 0.0) + 0.0001);
  float nDotL = max(dot(normal, lightDir), 0.0);
  return (kD * albedo / PI + specular) * radiance * nDotL;
}

float distributionGGX(vec3 normal, vec3 halfway, float roughness) {
  float a = roughness * roughness;
  float a2 = a * a;
  float nDotH = max(dot(normal, halfway), 0.0);
  float nDotH2 = nDotH * nDotH;
  float x = nDotH2 * (a2 - 1.0) + 1.0;
  return a2 / (PI * x * x);
}

float geometrySchlickGGX(float nDotV, float roughness, bool direct) {
  float r = roughness + 1.0;
  float k;
  if (direct) {
    k = (r*r) / 8.0;
  } else {
    k = (roughness * roughness) / 2.0;
  }
  return nDotV / (nDotV * (1.0 - k) + k);
}

float geometrySmith(vec3 normal, vec3 viewDir, vec3 lightDir, float roughness, bool direct) {
  float nDotV = max(dot(normal, viewDir), 0.0);
  float nDotL = max(dot(normal, lightDir), 0.0);
  float ggx2 = geometrySchlickGGX(nDotV, roughness, direct);
  float ggx1 = geometrySchlickGGX(nDotL, roughness, direct);
  return ggx1 * ggx2;
}

float geometrySmithBasic(float nDotV, float nDotL, float roughness) {
  float ggx2 = geometrySchlickGGX(nDotV, roughness, false);
  float ggx1 = geometrySchlickGGX(nDotL, roughness, false);
  return ggx1 * ggx2;
}

vec3 fresnelSchlick(float cosTheta, vec3 f0) {
  return f0 + (1.0 - f0) * pow(clamp(1.0 - cosTheta, 0.0, 1.0), 5.0);
}


// https://gpuopen.com/download/Bounded_VNDF_Sampling_for_Smith-GGX_Reflections.pdf
vec3 sampleGGXReflection(vec3 viewDir, float roughness, vec2 rand) {
    float roughnessSqr = roughness * roughness;
    vec3 i_std = normalize(vec3(viewDir.xy * roughnessSqr, viewDir.z));
    // Sample a spherical cap
    float phi = 2.0f * PI * rand.x;
    float a = clamp(roughnessSqr, 0.0, 1.0); // Eq. 6
    float s = 1.0f + length( vec2(viewDir.x, viewDir.y)); // Omit sgn for a <=1
    float a2 = a * a; float s2 = s * s;
    float k = (1.0f - a2) * s2 / (s2 + a2 * viewDir.z * viewDir.z); // Eq. 5
    float b = viewDir.z > 0 ? k * i_std.z : i_std.z;
    float z = fma(1.0f - rand.y, 1.0f + b, -b);
    float sinTheta = sqrt(clamp(1.0f - z * z, 0.0, 1.0));
    vec3 o_std = vec3(sinTheta * cos(phi), sinTheta * sin(phi), z);
    // Compute the microfacet normal m
    vec3 m_std = i_std + o_std;
    vec3 m = normalize(vec3(m_std.xy * roughnessSqr, m_std.z));
    // Return the reflection vector o
    return 2.0f * dot(viewDir, m) * m - viewDir;
}

// https://gpuopen.com/download/Bounded_VNDF_Sampling_for_Smith-GGX_Reflections.pdf
float ggxReflectionPDF (vec3 viewDir, vec3 lightDir, float roughness) {
    float roughnessSqr = roughness * roughness;
    vec3 halfway = normalize(viewDir + lightDir);
    float ndf = distributionGGX(vec3(0.0, 0.0, 1.0), halfway, roughness);
    vec2 ai = roughnessSqr * viewDir.xy;
    float len2 = dot(ai, ai);
    float t = sqrt(len2 + viewDir.z * viewDir.z);
    if (viewDir.z >= 0.0f) {
        float a = clamp(roughnessSqr, 0.0, 1.0); // Eq. 6
        float s = 1.0f + length(viewDir.xy); // Omit sgn for a <=1
        float a2 = a * a; float s2 = s * s;
        float k = (1.0f - a2) * s2 / (s2 + a2 * viewDir.z * viewDir.z); // Eq. 5
        return ndf / (2.0f * (k * viewDir.z + t)); // Eq. 8 * || dm/do ||
    }
    // Numerically stable form of the previous PDF for viewDir.z < 0
    return ndf * (t - viewDir.z) / (2.0f * len2); // = Eq. 7 * || dm/do ||
}

// Sample point on a hemisphere.
// See: "Physically Based Rendering" 2nd ed., section 13.6.1.
vec3 sampleDirCosine(vec2 uniformPoint)
{
    const float theta = asin(sqrt(uniformPoint.x));
    const float phi = TwoPI * uniformPoint.y;

    // Cosine-weighted
    return vec3(cos(phi) * sin(theta), sin(theta) * sin(phi), cos(theta));
}

vec3 sampleDirUniform(vec2 uniformPoint)
{
    const float phi = TwoPI * uniformPoint.y;

    // Uniform
    const float u1p = sqrt(max(0.0, 1.0 - uniformPoint.x * uniformPoint.x));
    return vec3(cos(phi) * u1p, sin(phi) * u1p, uniformPoint.x);
}

// Returns a halfway vector that was sampled according to GGX
vec3 sampleDirGGX(vec2 uniformPoint, float roughness) {
    float phi = 2.0 * PI * uniformPoint.x;
    float u = uniformPoint.y;
    float a = roughness * roughness;
    float theta = acos(sqrt((1.0 - u) / (1.0 + (a * a - 1.0) * u)));
    return vec3(cos(phi) * sin(theta), sin(theta) * sin(phi), cos(theta));
}

#endif
