#ifndef PBR_H
#define PBR_H

#include "consts.inc.glsl"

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

#endif
