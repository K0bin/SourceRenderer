#version 460

// Adapted from:
// Physically Based Rendering
// Copyright (c) 2017-2018 Michał Siejak
// MIT Licensed

#extension GL_GOOGLE_include_directive : enable
#extension GL_EXT_ray_query : enable
#extension GL_EXT_nonuniform_qualifier : enable
#extension GL_KHR_shader_subgroup_vote : enable
#extension GL_KHR_shader_subgroup_arithmetic : enable
#extension GL_EXT_shader_atomic_float : enable

#ifdef DEBUG
#extension GL_EXT_debug_printf : enable
#endif

layout(local_size_x = 256,
       local_size_y = 1,
       local_size_z = 1) in;

#define CS
#include "descriptor_sets.inc.glsl"
#include "util.inc.glsl"
#include "frame_set_common.inc.glsl"

const uint MaxMips = 11u;

layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 0) uniform texture2D envMap;
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 1, rgba16f) uniform coherent imageCube outputTexture[MaxMips];
/*layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 4) buffer irradianceSHBuffer {
    vec3[9u] coeffs;
} irradianceSH;*/
layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 2) uniform sampler samplerRepeat;

// Calculate normalized sampling direction vector based on current fragment coordinates (gl_GlobalInvocationID.xyz).
// This is essentially "inverse-sampling": we reconstruct what the sampling vector would be if we wanted it to "hit"
// this particular fragment in a cubemap.
// See: OpenGL core profile specs, section 8.13.
vec3 getSamplingVector(uvec2 texCoord, uint slice, uint texFaceLength)
{
    vec2 st = (texCoord + vec2(0.5)) / vec2(texFaceLength);
    vec2 uv = 2.0 * vec2(st.x, 1.0 - st.y) - vec2(1.0);

    vec3 ret;
    switch (slice) {
        case 0: ret = vec3(1.0,  uv.y, -uv.x); break;
        case 1: ret = vec3(-1.0, uv.y,  uv.x); break;
        case 2: ret = vec3(uv.x, 1.0, -uv.y); break;
        case 3: ret = vec3(uv.x, -1.0, uv.y); break;
        case 4: ret = vec3(uv.x, uv.y, 1.0); break;
        case 5: ret = vec3(-uv.x, uv.y, -1.0); break;
    }
    return normalize(ret);
}

vec2 directionToSphericalEnvmap(vec3 dir) {
    // Convert Cartesian direction vector to spherical coordinates.
    float phi   = atan(dir.z, dir.x);
    float theta = acos(dir.y);
    return vec2(phi / TwoPI, theta / PI);
}

vec4 sampleSphericalEnvmap(uvec2 xy, uint slice, uint texFaceLength) {
    vec3 v = getSamplingVector(xy, slice, texFaceLength);
    vec2 sphericalUV = directionToSphericalEnvmap(v);
    return textureLod(sampler2D(envMap, samplerRepeat), sphericalUV, 0.0);
}


void SpdDownsample(
        uvec2 workGroupID,
        uint localInvocationIndex,
        uint mips,
        uint numWorkGroups,
        uint slice
);
void SpdDownsample(
        uvec2 workGroupID,
        uint localInvocationIndex,
        uint mips,
        uint numWorkGroups,
        uint slice,
        uvec2 workGroupOffset
);
uvec2 ARmpRed8x8(uint a);

void main(void) {
    uint texLength = uint(imageSize(outputTexture[0]).x);
    uint nonZeroMips = findMSB(texLength); // Doesn't include mip 0. findLSB(1) == 0

    SpdDownsample(gl_WorkGroupID.xy,
            gl_LocalInvocationIndex,
            nonZeroMips,
            gl_NumWorkGroups.x * gl_NumWorkGroups.y, // Only the number of workgroups per slice
            gl_GlobalInvocationID.z);
}


// Irradiance probe SH
// https://cseweb.ucsd.edu/~ravir/papers/envmap/
// https://handmade.network/p/75/monter/blog/p/7288-engine_work__global_illumination_with_irradiance_probes
// https://andrew-pham.blog/2019/08/26/spherical-harmonics/
void updateCoeffs(vec3 hdr, float domega, vec3 normal) {
    /******************************************************************
     Update the coefficients (i.e. compute the next term in the
    integral) based on the lighting value hdr[3], the differential
    solid angle domega and cartesian components of surface normal x,y,z

    Inputs:  hdr = L(x,y,z) [note that x^2+y^2+z^2 = 1]
              i.e. the illumination at position (x,y,z)

              domega = The solid angle at the pixel corresponding to
        (x,y,z).  For these light probes, this is given by

        x,y,z  = Cartesian components of surface normal

    *********************************************************************/

    vec3[9u] coeffs;
    for (uint i = 0u; i < 9u; i++) {
        coeffs[i] = vec3(0.0);
    }

    for (uint col = 0u; col < 3u; col++) {
        float c;

        float w = hdr[col] * domega;

        /* L_{00}.  Note that Y_{00} = 0.282095 */
        c = 0.282095;
        coeffs[0u][col] += w * c;

        /* L_{1m}. -1 <= m <= 1.  The linear terms */
        c = 0.488603;
        coeffs[1u][col] += w * (c * normal.y); /* Y_{1-1} = 0.488603 y  */
        coeffs[2u][col] += w * (c * normal.z); /* Y_{10}  = 0.488603 z  */
        coeffs[3u][col] += w * (c * normal.x); /* Y_{11}  = 0.488603 x  */

        /* The Quadratic terms, L_{2m} -2 <= m <= 2 */

        /* First, L_{2-2}, L_{2-1}, L_{21} corresponding to xy,yz,xz */
        c = 1.092548;
        coeffs[4u][col] += w * (c * normal.x * normal.y); /* Y_{2-2} = 1.092548 xy */
        coeffs[5u][col] += w * (c * normal.y * normal.z); /* Y_{2-1} = 1.092548 yz */
        coeffs[7u][col] += w * (c * normal.x * normal.z); /* Y_{21}  = 1.092548 xz */

        /* L_{20}.  Note that Y_{20} = 0.315392 (3z^2 - 1) */
        c = 0.315392;
        coeffs[6u][col] += w * (c * (3.0 * normal.z * normal.z - 1.0));

        /* L_{22}.  Note that Y_{22} = 0.546274 (x^2 - y^2) */
        c = 0.546274;
        coeffs[8u][col] += w * (c * (normal.x * normal.x - normal.y * normal.y));
    }

    for (uint i = 0u; i < 9u; i++) {
        vec3 sum = subgroupAdd(coeffs[i]);
        if (subgroupElect()) {
            /*atomicAdd(irradianceSH.coeffs[i].x, sum.x);
            atomicAdd(irradianceSH.coeffs[i].y, sum.y);
            atomicAdd(irradianceSH.coeffs[i].z, sum.z);*/
        }
    }
}

float sinc(float x) {
    return abs(x) < 1.0e-4 ? 1.0 : sin(x) / x;
}

void updateIrradianceSH(vec3 radianceValue, uvec2 texPos, uint slice, uint texFaceLength) {
    vec3 normal = getSamplingVector(texPos, slice, texFaceLength);

    // One component is always -1.0 or 1.0 (see the switch in getSamplingVector)
    // After normalization it's 1.0 / length
    vec3 normalAbs = abs(normal);
    float maxAxis = max(max(normalAbs.x, normalAbs.y), normalAbs.z);
    float invLength = maxAxis;

    // Cube is -1.0 to 1.0 on 2 axis => 2*2 = 4
    float texelArea = 4.0 / float(texFaceLength * texFaceLength);
    // domega = texelArea / length^3
    float domega = texelArea * invLength * invLength * invLength;

    updateCoeffs(radianceValue, domega, normal);
}


// Single pass downscaler
// Based on: https://github.com/GPUOpen-Effects/FidelityFX-SPD/blob/master/ffx-spd/ffx_spd.h

//_____________________________________________________________/\_______________________________________________________________
#ifndef SPD_NO_WAVE_OPERATIONS
#extension GL_KHR_shader_subgroup_quad : require
#endif

layout(set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 3, std430)  coherent buffer SpdGlobalAtomicBuffer {
    uint counter[6u];
} spdGlobalAtomic;

shared vec4 spdIntermediate[16][16];

shared uint spdCounter;

vec4 SpdReduce4(vec4 v0, vec4 v1, vec4 v2, vec4 v3) {
    return (v0 + v1 + v2 + v3) * 0.25;
}

// Only last active workgroup should proceed
bool SpdExitWorkgroup(uint numWorkGroups, uint localInvocationIndex, uint slice)
{
    // global atomic counter
    if (localInvocationIndex == 0u)
    {
        spdCounter = atomicAdd(spdGlobalAtomic.counter[slice], 1u);
    }
    barrier();
    return (atomicAdd(spdGlobalAtomic.counter[slice], 0u) != (numWorkGroups - 1));
}

vec4 SpdReduceQuad(vec4 v)
{
    #ifndef SPD_NO_WAVE_OPERATIONS
    vec4 v0 = v;
    vec4 v1 = subgroupQuadSwapHorizontal(v);
    vec4 v2 = subgroupQuadSwapVertical(v);
    vec4 v3 = subgroupQuadSwapDiagonal(v);
    return SpdReduce4(v0, v1, v2, v3);
    #endif
    return v;
}

vec4 SpdReduceIntermediate(uvec2 i0, uvec2 i1, uvec2 i2, uvec2 i3)
{
    vec4 v0 = spdIntermediate[i0.x][i0.y];
    vec4 v1 = spdIntermediate[i1.x][i1.y];
    vec4 v2 = spdIntermediate[i2.x][i2.y];
    vec4 v3 = spdIntermediate[i3.x][i3.y];
    return SpdReduce4(v0, v1, v2, v3);
}

vec4 SpdLoad(ivec2 p, uint slice) {
    // Original SPD code says read mip 5 but the way it counts doesn't include mip 0 (full-res)
    return imageLoad(outputTexture[6], ivec3(p, int(slice)));
}

void SpdStore(ivec2 p, vec4 value, uint mip, uint slice) {
    imageStore(outputTexture[mip + 1u], ivec3(p, slice), value);
}

vec4 SpdReduceLoad4(uvec2 i0, uvec2 i1, uvec2 i2, uvec2 i3, uint slice)
{
    vec4 v0 = SpdLoad(ivec2(i0), slice);
    vec4 v1 = SpdLoad(ivec2(i1), slice);
    vec4 v2 = SpdLoad(ivec2(i2), slice);
    vec4 v3 = SpdLoad(ivec2(i3), slice);
    return SpdReduce4(v0, v1, v2, v3);
}

vec4 SpdReduceLoad4(uvec2 base, uint slice)
{
    return SpdReduceLoad4(
            uvec2(base + uvec2(0, 0)),
            uvec2(base + uvec2(0, 1)),
            uvec2(base + uvec2(1, 0)),
            uvec2(base + uvec2(1, 1)),
            slice);
}

vec4 SpdReduceLoadSourceImage4(uvec2 i0, uvec2 i1, uvec2 i2, uvec2 i3, uint slice, uint texFaceLength)
{
    vec4 v0 = sampleSphericalEnvmap(i0, slice, texFaceLength);
    vec4 v1 = sampleSphericalEnvmap(i1, slice, texFaceLength);
    vec4 v2 = sampleSphericalEnvmap(i2, slice, texFaceLength);
    vec4 v3 = sampleSphericalEnvmap(i3, slice, texFaceLength);
    imageStore(outputTexture[0], ivec3(i0, slice), v0);
    imageStore(outputTexture[0], ivec3(i1, slice), v1);
    imageStore(outputTexture[0], ivec3(i2, slice), v2);
    imageStore(outputTexture[0], ivec3(i3, slice), v3);
    //updateIrradianceSH(v0.xyz, i0, slice, texFaceLength);
    //updateIrradianceSH(v1.xyz, i1, slice, texFaceLength);
    //updateIrradianceSH(v2.xyz, i2, slice, texFaceLength);
    //updateIrradianceSH(v3.xyz, i3, slice, texFaceLength);
    return SpdReduce4(v0, v1, v2, v3);
}

vec4 SpdReduceLoadSourceImage(uvec2 base, uint slice, uint texFaceLength)
{
    return SpdReduceLoadSourceImage4(
            uvec2(base + uvec2(0, 0)),
            uvec2(base + uvec2(0, 1)),
            uvec2(base + uvec2(1, 0)),
            uvec2(base + uvec2(1, 1)),
            slice, texFaceLength);
}

void SpdDownsampleMips_0_1_Intrinsics(uint x, uint y, uvec2 workGroupID, uint localInvocationIndex, uint mip, uint slice)
{
    vec4 v[4];

    uint texFaceLength = uint(imageSize(outputTexture[0]).x); // It's a cubemap, just need one length

    ivec2 tex = ivec2(workGroupID.xy * 64) + ivec2(x * 2, y * 2);
    ivec2 pix = ivec2(workGroupID.xy * 32) + ivec2(x, y);
    v[0] = SpdReduceLoadSourceImage(tex, slice, texFaceLength);
    SpdStore(pix, v[0], 0, slice);

    tex = ivec2(workGroupID.xy * 64) + ivec2(x * 2 + 32, y * 2);
    pix = ivec2(workGroupID.xy * 32) + ivec2(x + 16, y);
    v[1] = SpdReduceLoadSourceImage(tex, slice, texFaceLength);
    SpdStore(pix, v[1], 0, slice);

    tex = ivec2(workGroupID.xy * 64) + ivec2(x * 2, y * 2 + 32);
    pix = ivec2(workGroupID.xy * 32) + ivec2(x, y + 16);
    v[2] = SpdReduceLoadSourceImage(tex, slice, texFaceLength);
    SpdStore(pix, v[2], 0, slice);

    tex = ivec2(workGroupID.xy * 64) + ivec2(x * 2 + 32, y * 2 + 32);
    pix = ivec2(workGroupID.xy * 32) + ivec2(x + 16, y + 16);
    v[3] = SpdReduceLoadSourceImage(tex, slice, texFaceLength);
    SpdStore(pix, v[3], 0, slice);

    if (mip <= 1)
    return;

    v[0] = SpdReduceQuad(v[0]);
    v[1] = SpdReduceQuad(v[1]);
    v[2] = SpdReduceQuad(v[2]);
    v[3] = SpdReduceQuad(v[3]);

    if ((localInvocationIndex % 4) == 0)
    {
        SpdStore(ivec2(workGroupID.xy * 16) +
        ivec2(x/2, y/2), v[0], 1, slice);
        spdIntermediate[x / 2][y / 2] = v[0];

        SpdStore(ivec2(workGroupID.xy * 16) +
        ivec2(x/2 + 8, y/2), v[1], 1, slice);
        spdIntermediate[x / 2 + 8][y / 2] = v[1];

        SpdStore(ivec2(workGroupID.xy * 16) +
        ivec2(x/2, y/2 + 8), v[2], 1, slice);
        spdIntermediate[x / 2][y / 2 + 8] = v[2];

        SpdStore(ivec2(workGroupID.xy * 16) +
        ivec2(x/2 + 8, y/2 + 8), v[3], 1, slice);
        spdIntermediate[x / 2 + 8][y / 2 + 8] = v[3];
    }
}

void SpdDownsampleMips_0_1_LDS(uint x, uint y, uvec2 workGroupID, uint localInvocationIndex, uint mip, uint slice)
{
    vec4 v[4];

    uint texFaceLength = uint(imageSize(outputTexture[0]).x); // It's a cubemap, just need one length

    ivec2 tex = ivec2(workGroupID.xy * 64) + ivec2(x * 2, y * 2);
    ivec2 pix = ivec2(workGroupID.xy * 32) + ivec2(x, y);
    v[0] = SpdReduceLoadSourceImage(tex, slice, texFaceLength);
    SpdStore(pix, v[0], 0, slice);

    tex = ivec2(workGroupID.xy * 64) + ivec2(x * 2 + 32, y * 2);
    pix = ivec2(workGroupID.xy * 32) + ivec2(x + 16, y);
    v[1] = SpdReduceLoadSourceImage(tex, slice, texFaceLength);
    SpdStore(pix, v[1], 0, slice);

    tex = ivec2(workGroupID.xy * 64) + ivec2(x * 2, y * 2 + 32);
    pix = ivec2(workGroupID.xy * 32) + ivec2(x, y + 16);
    v[2] = SpdReduceLoadSourceImage(tex, slice, texFaceLength);
    SpdStore(pix, v[2], 0, slice);

    tex = ivec2(workGroupID.xy * 64) + ivec2(x * 2 + 32, y * 2 + 32);
    pix = ivec2(workGroupID.xy * 32) + ivec2(x + 16, y + 16);
    v[3] = SpdReduceLoadSourceImage(tex, slice, texFaceLength);
    SpdStore(pix, v[3], 0, slice);

    if (mip <= 1)
    return;

    for (int i = 0; i < 4; i++)
    {
        spdIntermediate[x][y] = v[i];
        barrier();
        if (localInvocationIndex < 64)
        {
            v[i] = SpdReduceIntermediate(
                    uvec2(x * 2 + 0, y * 2 + 0),
                    uvec2(x * 2 + 1, y * 2 + 0),
                    uvec2(x * 2 + 0, y * 2 + 1),
                    uvec2(x * 2 + 1, y * 2 + 1)
            );
            SpdStore(ivec2(workGroupID.xy * 16) + ivec2(x + (i % 2) * 8, y + (i / 2) * 8), v[i], 1, slice);
        }
        barrier();
    }

    if (localInvocationIndex < 64)
    {
        spdIntermediate[x + 0][y + 0] = v[0];
        spdIntermediate[x + 8][y + 0] = v[1];
        spdIntermediate[x + 0][y + 8] = v[2];
        spdIntermediate[x + 8][y + 8] = v[3];
    }
}

void SpdDownsampleMips_0_1(uint x, uint y, uvec2 workGroupID, uint localInvocationIndex, uint mip, uint slice)
{
    #ifdef SPD_NO_WAVE_OPERATIONS
    SpdDownsampleMips_0_1_LDS(x, y, workGroupID, localInvocationIndex, mip, slice);
    #else
    SpdDownsampleMips_0_1_Intrinsics(x, y, workGroupID, localInvocationIndex, mip, slice);
    #endif
}


void SpdDownsampleMip_2(uint x, uint y, uvec2 workGroupID, uint localInvocationIndex, uint mip, uint slice)
{
    #ifdef SPD_NO_WAVE_OPERATIONS
    if (localInvocationIndex < 64)
    {
        vec4 v = SpdReduceIntermediate(
                uvec2(x * 2 + 0, y * 2 + 0),
                uvec2(x * 2 + 1, y * 2 + 0),
                uvec2(x * 2 + 0, y * 2 + 1),
                uvec2(x * 2 + 1, y * 2 + 1)
        );
        SpdStore(ivec2(workGroupID.xy * 8) + ivec2(x, y), v, mip, slice);
        // store to LDS, try to reduce bank conflicts
        // x 0 x 0 x 0 x 0 x 0 x 0 x 0 x 0
        // 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
        // 0 x 0 x 0 x 0 x 0 x 0 x 0 x 0 x
        // 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
        // x 0 x 0 x 0 x 0 x 0 x 0 x 0 x 0
        // ...
        // x 0 x 0 x 0 x 0 x 0 x 0 x 0 x 0
        spdIntermediate[x * 2 + y % 2][y * 2] = v;
    }
    #else
    vec4 v = spdIntermediate[x][y];
    v = SpdReduceQuad(v);
    // quad index 0 stores result
    if (localInvocationIndex % 4 == 0)
    {
        SpdStore(ivec2(workGroupID.xy * 8) + ivec2(x/2, y/2), v, mip, slice);
        spdIntermediate[x + (y / 2) % 2][y] = v;
    }
    #endif
}

void SpdDownsampleMip_3(uint x, uint y, uvec2 workGroupID, uint localInvocationIndex, uint mip, uint slice)
{
    #ifdef SPD_NO_WAVE_OPERATIONS
    if (localInvocationIndex < 16)
    {
        // x 0 x 0
        // 0 0 0 0
        // 0 x 0 x
        // 0 0 0 0
        vec4 v = SpdReduceIntermediate(
                uvec2(x * 4 + 0 + 0, y * 4 + 0),
                uvec2(x * 4 + 2 + 0, y * 4 + 0),
                uvec2(x * 4 + 0 + 1, y * 4 + 2),
                uvec2(x * 4 + 2 + 1, y * 4 + 2)
        );
        SpdStore(ivec2(workGroupID.xy * 4) + ivec2(x, y), v, mip, slice);
        // store to LDS
        // x 0 0 0 x 0 0 0 x 0 0 0 x 0 0 0
        // 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
        // 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
        // 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0
        // 0 x 0 0 0 x 0 0 0 x 0 0 0 x 0 0
        // ...
        // 0 0 x 0 0 0 x 0 0 0 x 0 0 0 x 0
        // ...
        // 0 0 0 x 0 0 0 x 0 0 0 x 0 0 0 x
        // ...
        spdIntermediate[x * 4 + y][y * 4] = v;
    }
    #else
    if (localInvocationIndex < 64)
    {
        vec4 v = spdIntermediate[x * 2 + y % 2][y * 2];
        v = SpdReduceQuad(v);
        // quad index 0 stores result
        if (localInvocationIndex % 4 == 0)
        {
            SpdStore(ivec2(workGroupID.xy * 4) + ivec2(x/2, y/2), v, mip, slice);
            spdIntermediate[x * 2 + y/2][y * 2] = v;
        }
    }
    #endif
}

void SpdDownsampleMip_4(uint x, uint y, uvec2 workGroupID, uint localInvocationIndex, uint mip, uint slice)
{
    #ifdef SPD_NO_WAVE_OPERATIONS
    if (localInvocationIndex < 4)
    {
        // x 0 0 0 x 0 0 0
        // ...
        // 0 x 0 0 0 x 0 0
        vec4 v = SpdReduceIntermediate(
                uvec2(x * 8 + 0 + 0 + y * 2, y * 8 + 0),
                uvec2(x * 8 + 4 + 0 + y * 2, y * 8 + 0),
                uvec2(x * 8 + 0 + 1 + y * 2, y * 8 + 4),
                uvec2(x * 8 + 4 + 1 + y * 2, y * 8 + 4)
        );
        SpdStore(ivec2(workGroupID.xy * 2) + ivec2(x, y), v, mip, slice);
        // store to LDS
        // x x x x 0 ...
        // 0 ...
        spdIntermediate[x + y * 2][0] = v;
    }
    #else
    if (localInvocationIndex < 16)
    {
        vec4 v = spdIntermediate[x * 4 + y][y * 4];
        v = SpdReduceQuad(v);
        // quad index 0 stores result
        if (localInvocationIndex % 4 == 0)
        {
            SpdStore(ivec2(workGroupID.xy * 2) + ivec2(x/2, y/2), v, mip, slice);
            spdIntermediate[x / 2 + y][0] = v;
        }
    }
    #endif
}

void SpdDownsampleMip_5(uvec2 workGroupID, uint localInvocationIndex, uint mip, uint slice)
{
    #ifdef SPD_NO_WAVE_OPERATIONS
    if (localInvocationIndex < 1)
    {
        // x x x x 0 ...
        // 0 ...
        vec4 v = SpdReduceIntermediate(
                uvec2(0, 0),
                uvec2(1, 0),
                uvec2(2, 0),
                uvec2(3, 0)
        );
        SpdStore(ivec2(workGroupID.xy), v, mip, slice);
    }
    #else
    if (localInvocationIndex < 4)
    {
        vec4 v = spdIntermediate[localInvocationIndex][0];
        v = SpdReduceQuad(v);
        // quad index 0 stores result
        if (localInvocationIndex % 4 == 0)
        {
            SpdStore(ivec2(workGroupID.xy), v, mip, slice);
        }
    }
    #endif
}

void SpdDownsampleMips_6_7(uint x, uint y, uint mips, uint slice)
{
    ivec2 tex = ivec2(x * 4 + 0, y * 4 + 0);
    ivec2 pix = ivec2(x * 2 + 0, y * 2 + 0);
    vec4 v0 = SpdReduceLoad4(tex, slice);
    SpdStore(pix, v0, 6, slice);

    tex = ivec2(x * 4 + 2, y * 4 + 0);
    pix = ivec2(x * 2 + 1, y * 2 + 0);
    vec4 v1 = SpdReduceLoad4(tex, slice);
    SpdStore(pix, v1, 6, slice);

    tex = ivec2(x * 4 + 0, y * 4 + 2);
    pix = ivec2(x * 2 + 0, y * 2 + 1);
    vec4 v2 = SpdReduceLoad4(tex, slice);
    SpdStore(pix, v2, 6, slice);

    tex = ivec2(x * 4 + 2, y * 4 + 2);
    pix = ivec2(x * 2 + 1, y * 2 + 1);
    vec4 v3 = SpdReduceLoad4(tex, slice);
    SpdStore(pix, v3, 6, slice);

    if (mips <= 7) return;
    // no barrier needed, working on values only from the same thread

    vec4 v = SpdReduce4(v0, v1, v2, v3);
    SpdStore(ivec2(x, y), v, 7, slice);
    spdIntermediate[x][y] = v;
}

void SpdDownsampleNextFour(uint x, uint y, uvec2 workGroupID, uint localInvocationIndex, uint baseMip, uint mips, uint slice)
{
    if (mips <= baseMip) return;
    barrier();
    SpdDownsampleMip_2(x, y, workGroupID, localInvocationIndex, baseMip, slice);

    if (mips <= baseMip + 1) return;
    barrier();
    SpdDownsampleMip_3(x, y, workGroupID, localInvocationIndex, baseMip + 1, slice);

    if (mips <= baseMip + 2) return;
    barrier();
    SpdDownsampleMip_4(x, y, workGroupID, localInvocationIndex, baseMip + 2, slice);

    if (mips <= baseMip + 3) return;
    barrier();
    SpdDownsampleMip_5(workGroupID, localInvocationIndex, baseMip + 3, slice);
}

uint ABfiM(uint src, uint ins, uint bits) {
    return bitfieldInsert(src, ins, 0, int(bits));
}

uint ABfe(uint src, uint off, uint bits) {
    return bitfieldExtract(src, int(off), int(bits));
}

// More complex remap 64x1 to 8x8 which is necessary for 2D wave reductions.
//  543210
//  ======
//  .xx..x
//  y..yy.
// Details,
//  LANE TO 8x8 MAPPING
//  ===================
//  00 01 08 09 10 11 18 19
//  02 03 0a 0b 12 13 1a 1b
//  04 05 0c 0d 14 15 1c 1d
//  06 07 0e 0f 16 17 1e 1f
//  20 21 28 29 30 31 38 39
//  22 23 2a 2b 32 33 3a 3b
//  24 25 2c 2d 34 35 3c 3d
//  26 27 2e 2f 36 37 3e 3f
uvec2 ARmpRed8x8(uint a){return uvec2(ABfiM(ABfe(a,2u,3u),a,1u),ABfiM(ABfe(a,3u,3u),ABfe(a,1u,2u),2u));}

void SpdDownsample(
        uvec2 workGroupID,
        uint localInvocationIndex,
        uint mips,
        uint numWorkGroups,
        uint slice
) {
    uvec2 sub_xy = ARmpRed8x8(localInvocationIndex % 64);
    uint x = sub_xy.x + 8 * ((localInvocationIndex >> 6) % 2);
    uint y = sub_xy.y + 8 * ((localInvocationIndex >> 7));
    SpdDownsampleMips_0_1(x, y, workGroupID, localInvocationIndex, mips, slice);

    SpdDownsampleNextFour(x, y, workGroupID, localInvocationIndex, 2, mips, slice);

    if (mips <= 6) return;

    memoryBarrierImage();

    if (SpdExitWorkgroup(numWorkGroups, localInvocationIndex, slice)) return;

    spdGlobalAtomic.counter[slice] = 0;

    // After mip 6 there is only a single workgroup left that downsamples the remaining up to 64x64 texels.
    SpdDownsampleMips_6_7(x, y, mips, slice);

    SpdDownsampleNextFour(x, y, uvec2(0,0), localInvocationIndex, 8, mips, slice);
}

void SpdDownsample(
        uvec2 workGroupID,
        uint localInvocationIndex,
        uint mips,
        uint numWorkGroups,
        uint slice,
        uvec2 workGroupOffset
) {
    SpdDownsample(workGroupID + workGroupOffset, localInvocationIndex, mips, numWorkGroups, slice);
}
