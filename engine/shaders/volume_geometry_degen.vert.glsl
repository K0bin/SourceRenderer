#version 450
#extension GL_ARB_separate_shader_objects : enable
#extension GL_GOOGLE_include_directive : enable
#extension GL_EXT_scalar_block_layout : enable

#include "descriptor_sets.inc.glsl"
#include "camera.inc.glsl"
#include "frame_set_volume.inc.glsl"
#include "morton_code.inc.glsl"

layout(location = 0) out float out_density;
layout(location = 1) out vec3 out_worldPosition;
layout(location = 2) out vec3 out_densityMapUV;

layout(push_constant) uniform VeryHighFrequencyUbo {
    mat4 model;
    uvec3 lodExtents;
    float threshold;
    uvec3 sliceCut;
    uint lod;
};

layout (set = DESCRIPTOR_SET_FREQUENT, binding = 0) uniform texture3D densityMap;

layout(set = DESCRIPTOR_SET_FREQUENT, binding = 7, scalar) readonly buffer indirectBuffer {
    uvec4 _padding;
    uvec4[] workgroupPositions;
};
layout(set = DESCRIPTOR_SET_FREQUENT, binding = 8, std430) uniform TriTable {
    int[256u][17u] tris;
};

const bool averageDebug = false;
vec3 interpolateVertices(uvec3 pos1, uvec3 pos2) {
    vec3 fpos1 = vec3(pos1) + 0.5;
    vec3 fpos2 = vec3(pos2) + 0.5;

    float value1 = texelFetch(sampler3D(densityMap, samplerNearest), ivec3(pos1), int(lod)).x;
    float value2 = texelFetch(sampler3D(densityMap, samplerNearest), ivec3(pos2), int(lod)).x;

    if (abs(value1 - threshold) < 0.00001
        || abs(value1 - value2) < 0.00001
        || any(greaterThan(pos2, sliceCut)))
        return fpos1;

    if (abs(value2 - threshold) < 0.00001
        || any(greaterThan(pos1, sliceCut)))
        return fpos2;

    if (!averageDebug) {
        float a = (threshold - value1) / (value2 - value1);
        return mix(fpos1, fpos2, a);
    } else
        return (fpos1 + fpos2) / 2.0; // debug with simple average
}


uvec3 indexOffset(uint idx) {
    return uvec3(
            ((idx >> 1u) ^ idx) & 1u,
            (idx >> 2u) & 1u,
            (idx >> 1u) & 1u
    );
}

vec3 interpolatedVertexOffsetFromIndexOffsets(uint idx1, uint idx2) {
    uvec3 vertexPos1 = indexOffset(idx1);
    uvec3 vertexPos2 = indexOffset(idx2);
    return interpolateVertices(vertexPos1, vertexPos2);
}

vec3 interpolatedVertexOffsetFromIndex(uint index) {
    // Naming of those two is confusing because I named them when I translated the loop and built the array index
    // from the loop index.
    // This function goes the other way around (array index -> loop index).
    // Code from the loop variant:
    // uint iDiv3 = i / 3u;
    // uint iMod3 = i % 3u;
    // uint index = iDiv3 + iMod3 * 4u;
    uint iMod3 = index / 4u;
    uint iDiv3 = index % 4u;

    uint idx1 = iDiv3 + uint(iMod3 == 1u) * 4u;
    uint idx2 = (iDiv3 + uint(iMod3 != 2u)) % 4u + uint(iMod3 != 0u) * 4u;

    return interpolatedVertexOffsetFromIndexOffsets(idx1, idx2);
}

vec3 calculateNormal(vec3 densityMapUV, uint normalLod) {
    vec3 normal = vec3(0.0);

    vec3 imgSize = vec3(lodExtents);
    vec3 singlePixel = vec3(1.0) / imgSize;

    normal.x = textureLod(sampler3D(densityMap, samplerLinear), densityMapUV - vec3(singlePixel.x, 0, 0), normalLod).x
    - textureLod(sampler3D(densityMap, samplerLinear), densityMapUV + vec3(singlePixel.x, 0, 0), normalLod).x;
    normal.y = textureLod(sampler3D(densityMap, samplerLinear), densityMapUV - vec3(0, singlePixel.y, 0), normalLod).x
    - textureLod(sampler3D(densityMap, samplerLinear), densityMapUV + vec3(0, singlePixel.y, 0), normalLod).x;
    normal.z = textureLod(sampler3D(densityMap, samplerLinear), densityMapUV - vec3(0, 0, singlePixel.z), normalLod).x
    - textureLod(sampler3D(densityMap, samplerLinear), densityMapUV + vec3(0, 0, singlePixel.z), normalLod).x;
    return normalize(normal + 1e-6);
}


void main(void) {
    vec3 densityMapSize = vec3(lodExtents);
    uint vtxkey = gl_VertexIndex;

    const uint workgroupSize = 4u * 4u * 4u;;
    const uint verticesPerThread = 15;
    uint workgroupId = gl_VertexIndex / (workgroupSize * verticesPerThread);
    uvec3 workgroupPosition = workgroupPositions[workgroupId].xyz;
    uint voxelId = gl_VertexIndex / verticesPerThread;
    uint voxelIdInWorkgroup = voxelId - workgroupId * workgroupSize * verticesPerThread;
    uint vertexIndexInVoxel = gl_VertexIndex % verticesPerThread;

    uvec3 base = workgroupPosition + vectorFromVoxelIndex(voxelIdInWorkgroup, uvec3(4u));

    uint voxelKey = 0u;
    for (uint z = 0u; z < 2u; z++) {
        for (uint y = 0u; y < 2u; y++) {
            for (uint x = 0u; x < 2u; x++) {
                uvec3 offset = uvec3(x, y, z);

                uvec3 pos = base + offset;

                float density = texelFetch(sampler3D(densityMap, samplerNearest), ivec3(pos), int(lod)).x;

                uint index = ((x + z) & 1u) + z * 2u + y * 4u;

                bool cutOff = any(greaterThan(pos, sliceCut));
                float densityI = !cutOff ? density : 0.001f;

                bool passes = densityI >= threshold;
                voxelKey |= uint(passes) << index;
            }
        }
    }

    if (voxelKey == 0u || voxelKey == 255u) {
        out_density = 0.0;
        out_densityMapUV = vec3(0.0);
        out_worldPosition = vec3(0.0);
        gl_PointSize = 1.0f;
        gl_Position = vec4(0.0);
        return;
    }

    int index = tris[voxelKey][1u + vertexIndexInVoxel];

    if (index == -1) {
        out_density = 0.0;
        out_densityMapUV = vec3(0.0);
        out_worldPosition = vec3(0.0);
        gl_PointSize = 1.0f;
        gl_Position = vec4(0.0);
        return;
    }

    vec3 interpolatedOffset = interpolatedVertexOffsetFromIndex(index);
    vec3 pos = vec3(base) + interpolatedOffset;

    vec3 densityMapPosition = pos / densityMapSize;
    out_densityMapUV = densityMapPosition;
    vec3 normal = calculateNormal(densityMapPosition, lod);

    // Look a bit inside the voxel. Interpolation moves the position to the point where we hit the threshold,
    // so look a bit under the surface.
    vec3 densityLookupPosition = densityMapPosition - normal * (1.0 / length(densityMapSize));
    out_density = textureLod(sampler3D(densityMap, samplerLinear), densityLookupPosition, lod).x;
    // out_density = threshold;

    mat4 mvp = camera.viewProj * model;
    gl_Position = mvp * vec4(pos, 1.0);
    out_worldPosition = (model * vec4(pos, 1.0)).xyz;

    gl_PointSize = 15.0f;
}
