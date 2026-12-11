#version 450
#extension GL_GOOGLE_include_directive : enable
// #extension GL_EXT_debug_printf : enable

#extension GL_EXT_scalar_block_layout : enable

#extension GL_KHR_shader_subgroup_basic : enable
#extension GL_KHR_shader_subgroup_arithmetic : enable
#extension GL_KHR_shader_subgroup_vote : enable
#extension GL_KHR_shader_subgroup_ballot : enable
#extension GL_KHR_shader_subgroup_shuffle : enable
#extension GL_EXT_maximal_reconvergence : enable
#extension GL_EXT_nonuniform_qualifier : enable

layout(constant_id = 0) const uint thresholdsCountConst = 0u;
layout(constant_id = 2) const bool culling = false;

layout(local_size_x = 4u, local_size_y = 4u, local_size_z = 4u) in;

#include "descriptor_sets.inc.glsl"
#include "frame_set_common.inc.glsl"
#include "morton_code.inc.glsl"

layout(set = DESCRIPTOR_SET_FREQUENT, binding = 0, std430) uniform EdgeTable {
    uint[256u] edges;
};

layout(set = DESCRIPTOR_SET_FREQUENT, binding = 1, std430) uniform TriTable {
    int[256u][17u] tris;
};

layout(set = DESCRIPTOR_SET_FREQUENT, binding = 2) uniform texture3D densityImage;

struct IndirectCommand {
    uint indexCount;
    uint instanceCount;
    uint firstIndex;
    int vertexOffset;
    uint firstInstance;
    uint _pad_to_16_0;
    uint _pad_to_16_1;
    uint _pad_to_16_2;
};
layout(set = DESCRIPTOR_SET_FREQUENT, binding = 3, std430) buffer indicesBuffer {
    IndirectCommand command;
    uint[] indices;
} indicesBuffers[16u];

struct ThresholdAndCut {
    uvec3 sliceCut;
    float threshold;
};
layout(set = DESCRIPTOR_SET_FREQUENT, binding = 4, scalar) uniform thresholds {
    ThresholdAndCut[16u] minThresholds;
};

layout(set = DESCRIPTOR_SET_FREQUENT, binding = 6, scalar) readonly buffer indirectBuffer {
    uvec4 _padding;
    uvec4[] workgroupPositions;
};

layout(set = DESCRIPTOR_SET_FREQUENT, binding = 8) uniform texture3D densityImageMin;
layout(set = DESCRIPTOR_SET_FREQUENT, binding = 9) uniform texture3D densityImageMax;

layout(push_constant, std430) uniform Config {
    uvec3 lodExtents;
    uint lod;
    uint thresholdsCount;
};


uvec3 relativeVoxelKeyPos(uint voxelKey) {
    return uvec3(
            ((voxelKey >> 1u) ^ voxelKey) & 1u,
            (voxelKey >> 2u) & 1u,
            (voxelKey >> 1u) & 1u
    );
}

uint relativeVoxelKeyIndex(uvec3 relativePos) {
    return ((relativePos.x + relativePos.z) & 1u) + relativePos.z * 2u + relativePos.y * 4u;
}

uint vertexKey(uvec3 pos1, uvec3 pos2) {
    uvec3 pos = pos1 + pos2;
    uvec3 size = uvec3(512u * 2u + 1u);
    return voxelIndex(pos, size);
}

uint vertexKeyFromRelativeVoxelKey(uvec3 invocationPos, uint idx1, uint idx2) {
    uvec3 vertexPos1 = invocationPos + relativeVoxelKeyPos(idx1);
    uvec3 vertexPos2 = invocationPos + relativeVoxelKeyPos(idx2);
    uint vtxKey = vertexKey(vertexPos1, vertexPos2);
    return vtxKey;
}

uint marchingCubesVertexKey(uvec3 invocationPos, uint index) {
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

    uint vtxKey = vertexKeyFromRelativeVoxelKey(invocationPos, idx1, idx2);
    return vtxKey;
}

const uint maxIndices = (512u * 512u * 512u) / 100u * 15u;
const uint primitiveRestart = 0xFFFFFFFFu;

const bool debugCullingAsPoints = false;

const uint RenderModeMarchingCubes = 0u;
const uint RenderModeDebugCubes = 1u;
const uint RenderModeSurfaceNet = 2u;
layout(constant_id = 1) const uint renderMode = RenderModeSurfaceNet;
const uvec3 cubePositions[8] = uvec3[8](
        uvec3(0, 0, 0), uvec3(1, 0, 0),
        uvec3(1, 1, 0), uvec3(0, 1, 0),
        uvec3(0, 0, 1), uvec3(1, 0, 1),
        uvec3(1, 1, 1), uvec3(0, 1, 1)
);
const uint cubeIndexCount = 18;
const int cubeIndices[cubeIndexCount] = int[cubeIndexCount](
        3, 7, 0, 4, 1, 5, 2, 6, -1, // Left, Front, Right
        3, 2, 7, 6, 4, 5, 0, 1, -1  // Top, Back, Bottom
);

uint surfaceNetEdgesMask(uint voxelKey, uvec3 base) {
    bool c0 = (voxelKey & (1u << relativeVoxelKeyIndex(uvec3(0u, 0u, 0u)))) != 0u;
    bool cx = (voxelKey & (1u << relativeVoxelKeyIndex(uvec3(1u, 0u, 0u)))) != 0u;
    bool cy = (voxelKey & (1u << relativeVoxelKeyIndex(uvec3(0u, 1u, 0u)))) != 0u;
    bool cz = (voxelKey & (1u << relativeVoxelKeyIndex(uvec3(0u, 0u, 1u)))) != 0u;

    uint edges = 0u;
    edges |= uint((c0 != cx) && all(greaterThan(base.yz, uvec2(0u)))) << 0u;
    edges |= uint((c0 != cy) && all(greaterThan(base.xz, uvec2(0u)))) << 1u;
    edges |= uint((c0 != cz) && all(greaterThan(base.xy, uvec2(0u)))) << 2u;
    return edges;
}

void emitSurfaceNetsQuadStrip(
        uint bufferIdx,
        uint index,
        uvec3 c0, uvec3 c1, uvec3 c2, uvec3 c3,
        bool flipWinding
) {
    uint v0 = vertexKey(c0, c0);
    uint v1 = vertexKey(c1, c1);
    uint v2 = vertexKey(c2, c2);
    uint v3 = vertexKey(c3, c3);

    indicesBuffers[bufferIdx].indices[index + 0u] = v0;
    indicesBuffers[bufferIdx].indices[index + 1u] = flipWinding ? v3 : v1;
    indicesBuffers[bufferIdx].indices[index + 2u] = flipWinding ? v1 : v3;
    indicesBuffers[bufferIdx].indices[index + 3u] = v2;
    indicesBuffers[bufferIdx].indices[index + 4u] = primitiveRestart;
}

void main() {
    uvec3 workgroupBase = culling ? workgroupPositions[gl_WorkGroupID.x].xyz : (gl_WorkGroupID * gl_WorkGroupSize);
    uvec3 base = workgroupBase + gl_LocalInvocationID;

    if (debugCullingAsPoints) {
        uint firstIndex = atomicAdd(indicesBuffers[0u].command.indexCount, 1);
        indicesBuffers[0u].command.instanceCount = 1u;
        if (firstIndex < maxIndices)
            indicesBuffers[0u].indices[firstIndex] = vertexKey(base, base);

        return;
    }

    if (subgroupAll(any(greaterThanEqual(base + uvec3(1u), lodExtents))))
    return;

    uint finalThresholdsCount = thresholdsCountConst == 0u ? thresholdsCount : thresholdsCountConst;
    const uint staticFinalThresholdsCount = thresholdsCountConst == 0u ? 16u : thresholdsCountConst;

    float[staticFinalThresholdsCount] thresholds;
    uvec3[staticFinalThresholdsCount] sliceCuts;
    uint[staticFinalThresholdsCount] voxelKeys;
    for (uint i = 0u; i < finalThresholdsCount; i++) {
        thresholds[i] = minThresholds[i].threshold;
        sliceCuts[i] = minThresholds[i].sliceCut;
        voxelKeys[i] = 0u;
    }

    bool density1AboveThreshold = false;
    bool density2AboveThreshold = false;

    if (any(greaterThanEqual(base + uvec3(1u), lodExtents)))
    return;

    bool empty = true;
    bool full = true;

    for (uint z = 0u; z < 2u; z++) {
        for (uint y = 0u; y < 2u; y++) {
            for (uint x = 0u; x < 2u; x++) {
                uvec3 offset = uvec3(x, y, z);

                uvec3 pos = base + offset;

                uvec3 sampleLocalPos = gl_LocalInvocationID + offset;
                float density = texelFetch(sampler3D(densityImage, samplerNearest), ivec3(pos), int(lod)).x;

                uint index = ((x + z) & 1u) + z * 2u + y * 4u;

                for (uint i = 0u; i < finalThresholdsCount; i++) {
                    bool cutOff = any(greaterThan(pos, sliceCuts[i]));
                    float densityI = !cutOff ? density : 0.001f;

                    bool passes = densityI >= thresholds[i];
                    empty = empty && !passes;
                    full = full && passes;
                    voxelKeys[i] |= uint(passes) << index;
                }
            }
        }
    }

    if (empty || full)
    return;

    //uint test = RenderModeMarchingCubes;
    uint test = RenderModeSurfaceNet;
    for (uint j = 0u; j < finalThresholdsCount; j++) {
        uint voxelKey = voxelKeys[j];
        if (voxelKey == 0u || voxelKey == 255u)
        continue;

        uint surfaceNetMask = 0u;
        uint indexCount;
        switch (test) {
            case RenderModeMarchingCubes: {
                indexCount = tris[voxelKey][0u];
                indexCount = min(indexCount, 15u);
            } break;

            case RenderModeDebugCubes:
                indexCount = cubeIndexCount;
                break;

            case RenderModeSurfaceNet: {
                surfaceNetMask = surfaceNetEdgesMask(voxelKey, base);
                indexCount = bitCount(surfaceNetMask) * 5u;
                // 1 quad per edge, 4 indices per quad (triangle strip) + 1 primitive restart.
                // TODO: Optimize it using triangle fans.
            } break;

            default:
                indexCount = 0u;
                break;
        }

        if (indexCount == 0u)
            continue;

        uint subgroupTotalIndices = subgroupAdd(indexCount);
        uint subgroupFirstIndex;
        if (subgroupElect())
        subgroupFirstIndex = atomicAdd(indicesBuffers[j].command.indexCount, subgroupTotalIndices);

        subgroupFirstIndex = subgroupBroadcastFirst(subgroupFirstIndex);
        uint firstIndex = subgroupFirstIndex + subgroupExclusiveAdd(indexCount);

        if (firstIndex + indexCount > maxIndices)
            continue;

        indicesBuffers[j].command.instanceCount = 1u;

        switch (test) {
            case RenderModeMarchingCubes: {
                for (uint i = 0u; i < indexCount; i++) {
                    int index = tris[voxelKey][1u + i];
                    indicesBuffers[j].indices[firstIndex + i] = index == -1 ? primitiveRestart : marchingCubesVertexKey(base, tris[voxelKey][1u + i]);
                }
            } break;

            case RenderModeDebugCubes: {
                for (uint i = 0u; i < indexCount; i++) {
                    int index = cubeIndices[i];
                    uvec3 vtx = cubePositions[max(0u, cubeIndices[i])] + base;
                    indicesBuffers[j].indices[firstIndex + i] = index == -1 ? primitiveRestart : vertexKey(vtx, vtx);
                }
            } break;

            case RenderModeSurfaceNet: {
                bool flipWinding = (voxelKey & (1u << relativeVoxelKeyIndex(uvec3(0u)))) == 0u;
                uint index = firstIndex;

                if ((surfaceNetMask & (1u << 0u)) != 0u) {
                    emitSurfaceNetsQuadStrip(
                            j, index,
                            base - uvec3(0u, 1u, 1u),
                            base - uvec3(0u, 0u, 1u),
                            base,
                            base - uvec3(0u, 1u, 0u),
                            flipWinding
                    );
                    index += 5u;
                }

                if ((surfaceNetMask & (1u << 1u)) != 0u) {
                    emitSurfaceNetsQuadStrip(
                            j, index,
                            base - uvec3(1u, 0u, 1u),
                            base - uvec3(1u, 0u, 0u),
                            base,
                            base - uvec3(0u, 0u, 1u),
                            flipWinding
                    );
                    index += 5u;
                }

                if ((surfaceNetMask & (1u << 2u)) != 0u) {
                    emitSurfaceNetsQuadStrip(
                            j, index,
                            base - uvec3(1u, 1u, 0u),
                            base - uvec3(0u, 1u, 0u),
                            base,
                            base - uvec3(1u, 0u, 0u),
                            flipWinding
                    );
                    index += 5u;
                }
            } break;

            default: break;
        }
    }
}
