#version 450
#extension GL_GOOGLE_include_directive : enable
// #extension GL_EXT_debug_printf : enable

layout(local_size_x = 8,
       local_size_y = 8,
       local_size_z = 1) in;

#include "descriptor_sets.inc.glsl"
#include "camera.inc.glsl"
#include "frame_set_common.inc.glsl"

const uint kernelSize = 64u;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 0, std140) uniform SSAOKernel {
  vec4 samples[kernelSize];
};
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 1) uniform texture2D noise;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 2) uniform texture2D depthMap;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 3, r16f) uniform writeonly image2D outputTexture;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 4) uniform sampler noiseSampler;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 5) uniform texture2D viewSpaceNormals;

#define CS
#include "util.inc.glsl"

// REFERENCE:
// http://john-chapman-graphics.blogspot.com/2013/01/ssao-tutorial.html
// https://learnopengl.com/Advanced-Lighting/SSAO
// https://github.com/SaschaWillems/Vulkan/blob/master/data/shaders/glsl/ssao/ssao.frag

layout(push_constant, std430) uniform PushConsts {
    float radius;
    float bias;
};

void main() {
  ivec2 outputPx = ivec2(gl_GlobalInvocationID.xy);

  ivec2 outputSize = imageSize(outputTexture);
  if (any(greaterThanEqual(outputPx, outputSize))) {
      return;
  }

  // 0.25 because our output may be half-res and 0.5 would put us between two texels.
  vec2 texCoord = (vec2(outputPx) + 0.25) / vec2(outputSize);
  texCoord = snapToTexel(texCoord, outputSize);

  float depth = textureLod(sampler2D(depthMap, samplerNearest), texCoord, 0).x;
  vec3 fragPos = viewSpacePosition(texCoord, depth, camera.invProj);
  vec3 normal = textureLod(sampler2D(viewSpaceNormals, samplerNearest), texCoord, 0).xyz;

  ivec2 noiseTexCoord = ivec2(gl_GlobalInvocationID.xy) % textureSize(sampler2D(noise, samplerNearest), 0);
  vec2 noiseXY = texelFetch(sampler2D(noise, noiseSampler), ivec2(noiseTexCoord), 0).xy;
  vec3 randomVec = normalize(vec3(noiseXY, 0.0));

  vec3 tangent = normalize(randomVec - normal * dot(randomVec, normal));
  vec3 bitangent = cross(normal, tangent);
  mat3 TBN = mat3(tangent, bitangent, normal);

  float occlusion = 0.0;

  for (uint i = 0; i < kernelSize; i++) {
    vec3 samplePos = TBN * samples[i].xyz;
    samplePos = fragPos + samplePos * radius;

    vec4 offset = vec4(samplePos, 1.0);
    offset.y = -offset.y;
    offset = camera.proj * offset;
    offset.xy /= offset.w;
    offset.xy = offset.xy * 0.5 + 0.5;

    float sampleDepth = textureLod(sampler2D(depthMap, samplerNearest), offset.xy, 0).x;
    float sampleZ = linearizeDepth(sampleDepth, camera.zNear, camera.zFar);

    float rangeCheck = smoothstep(0.0, 1.0, radius / abs(fragPos.z - sampleZ));
    occlusion += float(sampleZ <= samplePos.z - bias) * rangeCheck;
  }
  occlusion = 1.0 - (occlusion / kernelSize);
  imageStore(outputTexture, outputPx, vec4(occlusion, 0.0, 0.0, 0.0));
}
