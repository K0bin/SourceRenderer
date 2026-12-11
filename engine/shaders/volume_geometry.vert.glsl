#version 450
#extension GL_ARB_separate_shader_objects : enable
#extension GL_GOOGLE_include_directive : enable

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


vec3 surfaceNetsVertexPos(uvec3 cellBase) {
    uvec3 cornerPos[8];
    uint cornerInsideMask = 0u;

    for (uint i = 0u; i < 8u; i++) {
        uvec3 offset = uvec3(
                ((i >> 1u) ^ i) & 1u,
                (i >> 2u) & 1u,
                (i >> 1u) & 1u
        );
        uvec3 p = cellBase + offset;
        cornerPos[i] = p;

        float d = texelFetch(sampler3D(densityMap, samplerNearest), ivec3(p), int(lod)).x;
        cornerInsideMask |= uint(d >= threshold) << i;
    }

    vec3 avgPos = vec3(0.0);
    uint crossings = 0u;

    const uvec2 cellEdges[12] = uvec2[12] (
        uvec2(0u, 1u), uvec2(1u, 2u), uvec2(2u, 3u), uvec2(3u, 0u), // bottom (y = 0)
        uvec2(4u, 5u), uvec2(5u, 6u), uvec2(6u, 7u), uvec2(7u, 4u), // top    (y = 1)
        uvec2(0u, 4u), uvec2(1u, 5u), uvec2(2u, 6u), uvec2(3u, 7u)  // vertical pillars
    );
    for (uint e = 0u; e < 12u; e++) {
        uint i0 = cellEdges[e].x;
        uint i1 = cellEdges[e].y;
        bool corner0Inside = (cornerInsideMask & (1u << i0)) != 0u;
        bool corner1Inside = (cornerInsideMask & (1u << i1)) != 0u;
        if (corner0Inside != corner1Inside) {
            avgPos += interpolateVertices(cornerPos[i0], cornerPos[i1]);
            crossings++;
        }
    }

    return crossings > 0u ? (avgPos / float(crossings)) : (vec3(cellBase) + 0.5);
}


vec3 vertexPosFromKey(uint vertexKey) {
    uvec3 size = uvec3(512u * 2u + 1u);
    uvec3 pos = vectorFromVoxelIndex(vertexKey, size);

    uvec3 pos1 = pos / 2u;
    uvec3 pos2 = pos1 + (pos % 2u);

    if (pos1 == pos2) {
        return surfaceNetsVertexPos(pos1);
    }

    return interpolateVertices(pos1, pos2);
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

    vec3 pos = vertexPosFromKey(vtxkey);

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
