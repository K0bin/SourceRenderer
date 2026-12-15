#version 450
#extension GL_ARB_separate_shader_objects: enable
#extension GL_GOOGLE_include_directive: enable

#define CS

#include "descriptor_sets.inc.glsl"
#include "consts.inc.glsl"
#include "pbr.inc.glsl"
#include "camera.inc.glsl"
#include "util.inc.glsl"
#include "frame_set_volume.inc.glsl"

// Port of https://github.com/lenniuhr/CinematicVRT to act as a reference

layout (local_size_x = 8, local_size_y = 8, local_size_z = 1) in;

layout (push_constant, std430) uniform Params {
    mat4 model;
    mat4 invModel;
    vec3 f0;
    float sd;              // surface-scattering strength (HLSL _SD)
    float gPhase;          // Henyey-Greenstein g
    float increaseThreshold;
    float divergeStrength;
    float volumeClampRadius;
};

layout (set = DESCRIPTOR_SET_FREQUENT, binding = 0) uniform texture3D densityMap;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 1) uniform texture2D albedoTransferFunction;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 2) uniform texture2D roughnessTransferFunction;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 3) uniform texture2D metalnessTransferFunction;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 4) uniform textureCube envMapDiffuse;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 5) uniform textureCube envMapSpecular;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 6, rgba32f) uniform writeonly image2D outImage;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 7) uniform texture3D densityMapMax;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 8) uniform texture3D densityMapMin;

// HLSL _ViewParams / _VolumeTexelSize, derived from the camera and the density texture.
// y is negative because the compute grid has its origin at the top (Unity's screen UV starts at the bottom);
// same convention as volume_geometry.frag.glsl (viewY = -ndc.y / proj[1][1]).
#define _ViewParams vec3(2.0 / camera.proj[0][0], -2.0 / camera.proj[1][1], 1.0)
#define _VolumeTexelSize (1.0 / vec3(textureSize(sampler3D(densityMap, samplerNearest), 0)))

struct Ray {
    vec3 originOS;
    vec3 dirOS;
    vec3 dirWS;
    int type;
};

struct RayTracingMaterial {
    vec3 color;
    float roughness;
    float metallic;
    float alpha;
    float reflectance;
};

struct HitInfo {
    bool didHit;
    float dist;
    vec3 hitPointOS;
    vec3 normalOS;
    vec3 gradient;
    RayTracingMaterial material;
    bool debug;
};

const vec3 BoxMin = vec3(-0.5, -0.5, -0.5);
const vec3 BoxMax = vec3(0.5, 0.5, 0.5);
const float SmallOffset = 0.000;

bool inVolumeBoundsModelSpace(vec3 positionModelSpace) {
    return positionModelSpace.x > BoxMin.x && positionModelSpace.y > BoxMin.y && positionModelSpace.z > BoxMin.z
    && positionModelSpace.x < BoxMax.x && positionModelSpace.y < BoxMax.y && positionModelSpace.z < BoxMax.z;
}

// Returns the volume coords in range [0, 1].
vec3 voxelPosToUVW(vec3 positionModelSpace) {
    return inverseLerp(BoxMin, BoxMax, positionModelSpace);
}

Ray makeRay(vec2 screenUV, mat4 worldToObjectMat, vec2 pixelOffset) {
    vec3 viewPointLocal = vec3(screenUV - 0.5 + pixelOffset, 1) * _ViewParams;
    vec3 viewPoint = (camera.invView * vec4(viewPointLocal, 1)).xyz;

    vec3 originWS = camera.position.xyz;
    vec3 dirWS = normalize(viewPoint - originWS);

    Ray ray;
    ray.originOS = (worldToObjectMat * vec4(originWS, 1)).xyz;
    ray.dirOS = normalize(mat3(worldToObjectMat) * dirWS);
    ray.dirWS = dirWS;
    ray.type = 0;
    return ray;
}

Ray makeRay(vec2 screenUV, mat4 worldToObjectMat, vec2 pixelOffset, vec2 jitter) {
    vec3 viewPointLocal = vec3(screenUV - 0.5 + pixelOffset, 1) * _ViewParams;
    vec3 viewPoint = (camera.invView * vec4(viewPointLocal, 1.0)).xyz;

    // Jitter ray origin
    vec3 camRight = camera.invView[0].xyz;
    vec3 camUp = camera.invView[1].xyz;
    vec3 originWS = camera.position.xyz + camRight * jitter.x + camUp * jitter.y;
    vec3 dirWS = normalize(viewPoint - originWS);

    Ray ray;
    ray.originOS = (worldToObjectMat * vec4(originWS, 1)).xyz;
    ray.dirOS = normalize(mat3(worldToObjectMat) * dirWS);
    ray.dirWS = dirWS;
    ray.type = 0;
    return ray;
}

Ray makeRay(vec2 screenUV, mat4 worldToObjectMat) {
    return makeRay(screenUV, worldToObjectMat, vec2(0, 0));
}

bool RayBoundingBoxModelSpace(Ray ray, out vec3 hitPoint) {
    // Return hit when ray origin is in bounds
    if (inVolumeBoundsModelSpace(ray.originOS)) {
        hitPoint = ray.originOS;
        return true;
    }

    vec3 invDir = 1.0 / ray.dirOS;
    vec3 tMin = (BoxMin - ray.originOS) * invDir;
    vec3 tMax = (BoxMax - ray.originOS) * invDir;
    vec3 t1 = min(tMin, tMax);
    vec3 t2 = max(tMin, tMax);
    float tNear = max(max(t1.x, t1.y), t1.z);
    float tFar = min(min(t2.x, t2.y), t2.z);

    if (tNear >= 0) {
        bool didHit = tNear <= tFar;
        hitPoint = ray.originOS + ray.dirOS * (tNear + SmallOffset); // Push the position inside the box
        return didHit;
    }
    hitPoint = vec3(0.0);
    return false;
}

void clampBounds(vec3 uv, uvec3 densityTexSize, inout float density) {
    // Clamp bounds
    vec3 w = 1.0 / vec3(densityTexSize);

    if (uv.x < w.x || uv.y < w.y || uv.z < w.z) {
        vec3 edge = inverseLerp(w, vec3(0.0), uv);
        density = mix(density, -1000.0, maxComponent(edge));
    }
    if (uv.x > 1.0 - w.x || uv.y > 1.0 - w.y || uv.z > 1.0 - w.z) {
        vec3 edge = inverseLerp(1.0 - w, vec3(1.0), uv);
        density = mix(density, -1000.0, maxComponent(edge));
    }

    // Clamp cylinder
    float x = maxComponent(w);

    if (distance(uv.xy, vec2(0.5, 0.5)) > volumeClampRadius) {
        density = mix(density, -1000.0, inverseLerp(volumeClampRadius, volumeClampRadius + x, distance(uv.xy, vec2(0.5, 0.5))));
    }
}

void sampleGradientAndNormal(vec3 uv, uvec3 densityMapSize, out vec3 gradient, out vec3 normal) {
    vec3 w = 1.0 / vec3(densityMapSize);

    vec3 uvX1 = uv + w * vec3(1, 0, 0);
    vec3 uvX2 = uv + w * vec3(-1, 0, 0);
    vec3 uvY1 = uv + w * vec3(0, 1, 0);
    vec3 uvY2 = uv + w * vec3(0, -1, 0);
    vec3 uvZ1 = uv + w * vec3(0, 0, 1);
    vec3 uvZ2 = uv + w * vec3(0, 0, -1);

    float x1 = textureLod(sampler3D(densityMap, samplerLinear), uvX1, 0.0).r;
    float x2 = textureLod(sampler3D(densityMap, samplerLinear), uvX2, 0.0).r;
    float y1 = textureLod(sampler3D(densityMap, samplerLinear), uvY1, 0.0).r;
    float y2 = textureLod(sampler3D(densityMap, samplerLinear), uvY2, 0.0).r;
    float z1 = textureLod(sampler3D(densityMap, samplerLinear), uvZ1, 0.0).r;
    float z2 = textureLod(sampler3D(densityMap, samplerLinear), uvZ2, 0.0).r;

    gradient = vec3(x2 - x1, y2 - y1, z2 - z1);

    clampBounds(uvX1, densityMapSize, x1);
    clampBounds(uvX2, densityMapSize, x2);
    clampBounds(uvY1, densityMapSize, y1);
    clampBounds(uvY2, densityMapSize, y2);
    clampBounds(uvZ1, densityMapSize, z1);
    clampBounds(uvZ2, densityMapSize, z2);

    normal = normalize(vec3(x2 - x1, y2 - y1, z2 - z1 ));
}

float densityToSigma(float density) {
    float alpha = textureLod(sampler2D(albedoTransferFunction, samplerLinear), vec2(density, 0.5), 0.0).a;
    return max(alpha, 0.0000001);
}

RayTracingMaterial sampleMaterial(float density, vec3 gradient) {
    vec4 albedoAndAlpha = textureLod(sampler2D(albedoTransferFunction, samplerLinear), vec2(density, 0.0), 0.0);

    RayTracingMaterial material;
    material.color = albedoAndAlpha.rgb;
    material.alpha = albedoAndAlpha.a;
    material.roughness = textureLod(sampler2D(roughnessTransferFunction, samplerLinear), vec2(density, 0.0), 0.0).r;
    material.metallic = textureLod(sampler2D(metalnessTransferFunction, samplerLinear), vec2(density, 0.0), 0.0).r;
    material.reflectance = sqrt(f0.x / 0.16);   // the HLSL BRDFs compute f0 = 0.16 * reflectance^2; this reproduces the f0 push constant
    return material;
}

uvec3 mipSize(uvec3 mipZeroSize, uint level) {
    return uvec3(
            max(1u, mipZeroSize.x >> level),
            max(1u, mipZeroSize.y >> level),
            max(1u, mipZeroSize.z >> level)
    );
}

bool isInvalid(ivec3 octreeVoxelPos, uint level, uvec3 densityMapSize) {
    uvec3 dim = ivec3(mipSize(densityMapSize, level));
    return any(greaterThanEqual(octreeVoxelPos, dim)) || any(lessThan(octreeVoxelPos, ivec3(0)));
}

// parentLevel is the coarser level, the child is on parentLevel - 1.
ivec3 GetChildOctreePos(uint parentLevel, ivec3 parentVoxelPos, vec3 uv, uvec3 densityMapSize) {
    // Calculate the inner borders between the 8 child cells
    uvec3 dim = mipSize(densityMapSize, parentLevel);
    vec3 innerBorder01 = ((vec3(parentVoxelPos) + vec3(0.5, 0.5, 0.5)) / dim);

    // Child id is in range [2 * parentVoxelPos, 2 * parentVoxelPos + 1]
    ivec3 offset = ivec3(0);
    offset.x = (uv.x > innerBorder01.x) ? 1 : 0;
    offset.y = (uv.y > innerBorder01.y) ? 1 : 0;
    offset.z = (uv.z > innerBorder01.z) ? 1 : 0;

    ivec3 childId = parentVoxelPos * 2 + offset;
    return childId;
}

float rayOctreeT(uint level, ivec3 currentPos, vec3 position, vec3 dirOS, uvec3 densityMapSize, out ivec3 newVoxelPos) {
    newVoxelPos = currentPos;

    // Get the number of cells in the current octree level
    uvec3 dim = mipSize(densityMapSize, level + 1u);

    // Get cell min and max in OS from the cell id [0, dim] => [-0.5, 0.5]
    vec3 cellMinOS = BoxMin + (vec3(currentPos) / vec3(dim));
    vec3 cellMaxOS = BoxMin + ((vec3(currentPos) + vec3(1, 1, 1)) / vec3(dim));

    vec3 cellBorder = vec3(0.0);
    cellBorder.x = (dirOS.x > 0) ? cellMaxOS.x : cellMinOS.x;
    cellBorder.y = (dirOS.y > 0) ? cellMaxOS.y : cellMinOS.y;
    cellBorder.z = (dirOS.z > 0) ? cellMaxOS.z : cellMinOS.z;

    vec3 invDir = 1.0 / dirOS;
    vec3 t = (cellBorder - position) * invDir;

    // TODO control if t is positive
    if (t.x < t.y && t.x < t.z) {
        newVoxelPos = currentPos + int(sign(dirOS.x)) * ivec3(1, 0, 0);
        return t.x;
    } else if (t.y < t.x && t.y < t.z) {
        newVoxelPos = currentPos + int(sign(dirOS.y)) * ivec3(0, 1, 0);
        return t.y;
    } else if (t.z < t.y && t.z < t.x) {
        newVoxelPos = currentPos + int(sign(dirOS.z)) * ivec3(0, 0, 1);
        return t.z;
    }
    return t.x;
}

// ------------------------------------------------------------------ PhaseFunction.hlsl
// Samples the Henyey-Greenstein phase function and returns a outgoing direction.
// direction: the ingoing direction.
// g: the scattering coefficient g in range [-1, 1].
vec3 samplePhaseHG(vec3 direction, float g, vec2 random) {
    float cosTheta;
    if (abs(g) < 1e-3) {
        cosTheta = 1.0 - 2.0 * random.x;
    } else {
        float sqrTerm = (1.0 - g * g) / (1.0 - g + 2.0 * g * random.x);
        cosTheta = (1.0 + g * g - sqrTerm * sqrTerm) / (2.0 * g);
    }

    float sinTheta = sqrt(max(0.0, 1.0 - cosTheta * cosTheta));
    float phi = 2.0 * PI * random.y;

    // HLSL: CoordinateSystem(direction, v1, v2) + SphericalDirection(sinTheta, cosTheta, phi, v1, v2, direction)
    // = sinTheta*cos(phi)*v1 + sinTheta*sin(phi)*v2 + cosTheta*direction, which is getNormalMat(direction) * (...)
    return getNormalMat(direction) * vec3(sinTheta * cos(phi), sinTheta * sin(phi), cosTheta);
}

// ------------------------------------------------------------------ PBR.hlsl (fresnelSchlick, D_GGX, G_Smith come from pbr.inc.glsl)
float disneyDiffuseFactor(float NoV, float NoL, float VoH, float roughness) {
    float alpha = roughness * roughness;
    float FD90 = 0.5 + 2.0 * alpha * VoH * VoH;
    float F_in = fresnelSchlick90(NoL, 1.0, FD90);
    float F_out = fresnelSchlick90(NoV, 1.0, FD90);
    return F_in * F_out;
}

vec3 SampleSpecularMicrofacetBRDF(in vec3 V, in vec3 N, in RayTracingMaterial mat, in vec2 random, out vec3 nextFactor) {
    // important sample GGX
    // pdf = D * cos(theta) * sin(theta)
    vec3 localH = sampleDirGGX(random, mat.roughness);   // pbr.inc.glsl, same maths as the HLSL
    vec3 H = getNormalMat(N) * localH;                   // util.inc.glsl, HLSL getNormalSpace

    vec3 L = reflect(-V, H);

    // all required dot products
    float NoV = clamp(dot(N, V), 0.0, 1.0);
    float NoL = clamp(dot(N, L), 0.0, 1.0);
    float NoH = clamp(dot(N, H), 0.0, 1.0);
    float VoH = clamp(dot(V, H), 0.0, 1.0);

    // F0 for dielectics in range [0.0, 0.16]
    // default FO is (0.16 * 0.5^2) = 0.04
    vec3 f0 = vec3(0.16 * (mat.reflectance * mat.reflectance));
    // in case of metals, baseColor contains F0
    f0 = mix(f0, mat.color, mat.metallic);

    // specular microfacet (cook-torrance) BRDF
    vec3 F = fresnelSchlick(VoH, f0);                        // pbr.inc.glsl
    float D = distributionGGX(N, H, mat.roughness);          // pbr.inc.glsl, HLSL D_GGX
    // HLSL G_Smith: Schlick-GGX with the Disney roughness remap r = 0.5 + 0.5 * roughness and NoV/NoL clamped to 0.001
    float G = geometrySmithBasic(max(NoV, 0.001), max(NoL, 0.001), 0.5 + 0.5 * mat.roughness);
    nextFactor = F * G * VoH / max(NoH * NoV, 0.001);

    return L;
}

vec3 SampleDiffuseMicrofacetBRDF(in vec3 V, in vec3 N, in RayTracingMaterial mat, in vec2 random, out vec3 nextFactor) {
    // important sampling diffuse
    // pdf = cos(theta) * sin(theta) / PI
    // sampled indirect diffuse direction in normal space (pbr.inc.glsl; HLSL: theta from random.y, phi from random.x)
    vec3 localDiffuseDir = sampleDirCosine(vec2(random.y, random.x));
    vec3 L = getNormalMat(N) * localDiffuseDir;   // util.inc.glsl, HLSL getNormalSpace

    // half vector
    vec3 H = normalize(V + L);
    float VoH = clamp(dot(V, H), 0.0, 1.0);
    float NoV = clamp(dot(N, V), 0.0, 1.0);
    float NoL = clamp(dot(N, L), 0.0, 1.0);

    // F0 for dielectics in range [0.0, 0.16]
    // default FO is (0.16 * 0.5^2) = 0.04
    vec3 f0 = vec3(0.16 * (mat.reflectance * mat.reflectance));
    // in case of metals, baseColor contains F0
    f0 = mix(f0, mat.color, mat.metallic);
    vec3 F = fresnelSchlick(VoH, f0);

    //vec3 notSpec = vec3(1.0, 1.0, 1.0) - F; // if not specular, use as diffuse
    //notSpec *= (1.0 - metallicness); // no diffuse for metals

    float disney = disneyDiffuseFactor(NoV, NoL, VoH, mat.roughness);

    nextFactor = disney * (1.0 - mat.metallic) * mat.color;

    return L;
}

// ------------------------------------------------------------------ Environment.hlsl
mat3 AngleAxis3x3(float angle, vec3 axis) {
    float c = cos(angle);
    float s = sin(angle);

    float t = 1 - c;
    float x = axis.x;
    float y = axis.y;
    float z = axis.z;

    // HLSL float3x3 lists rows, GLSL mat3 lists columns, hence the transpose
    return transpose(mat3(
            t * x * x + c, t * x * y - s * z, t * x * z + s * y,
            t * x * y + s * z, t * y * y + c, t * y * z - s * x,
            t * x * z - s * y, t * y * z + s * x, t * z * z + c
    ));
}

vec4 SampleEnvironment(vec3 dirWS, int rayType) {
    vec4 skyData;
    if (rayType == 0) {
        // From camera
        skyData = textureLod(samplerCube(envMapSpecular, samplerLinear), dirWS, 0.0);

        // Clamp to prevent fireflys when a ray randomly passes through the volume
        skyData = clamp(skyData, 0.0, 2.0);
    } else if (rayType == 1) {
        // Diffuse bounce
        skyData = textureLod(samplerCube(envMapDiffuse, samplerLinear), dirWS, 0.0);
    } else if (rayType == 2) {
        // Specular bounce
        skyData = textureLod(samplerCube(envMapSpecular, samplerLinear), dirWS, 0.0);
    }

    return skyData;
}

// ------------------------------------------------------------------ CinematicRendering.hlsl
const uint MaxSteps = 300u;
HitInfo deltaTrackOctree(vec3 position, Ray ray, uvec3 densityMapSize, uint densityMapMips, inout uint rngState) {
    HitInfo hitInfo = HitInfo(false, 0.0, vec3(0.0), vec3(0.0), vec3(0.0), RayTracingMaterial(vec3(0.0), 0.0, 0.0, 0.0, 0.0), false);

    vec3 uv = voxelPosToUVW(position);

    uint octreeLevels = densityMapMips - 1u; // The min/max textures don't have the highest resolution level.

    // Initialize octree variables
    uint octreeLevel = octreeLevels - 1u;

    uvec3 dim = max(uvec3(1u), densityMapSize >> octreeLevel);
    ivec3 octreeVoxelPos = ivec3(uv * dim);

    float t = 0.0;
    vec3 dirWS = mat3(model) * ray.dirOS;
    float factor = 1.0 / length(dirWS);

    for (int i = 0; i < MaxSteps; i++) {
        vec3 prevSamplePos = position + ray.dirOS * t;
        vec3 prevUV = voxelPosToUVW(prevSamplePos);

        float octreeValue = texelFetch(sampler3D(densityMapMax, samplerNearest), octreeVoxelPos, int(octreeLevel)).x;
        float sigmaTCell = densityToSigma(octreeValue);

        float meanFreePath = 1.0 / sigmaTCell;
        float cellSize = 1.0 / float(mipSize(densityMapSize, octreeLevel));

        if (octreeLevel > 0u && meanFreePath < cellSize * increaseThreshold) {
            octreeVoxelPos = GetChildOctreePos(octreeLevel, octreeVoxelPos, prevUV, densityMapSize);
            octreeLevel--;
        } else if (octreeLevel < octreeLevels - 1u) {
            // If octree level < octreeLevels - 1 and level not reduced
            float parentCellSize = 1.0 / float(1u << (octreeLevel + 1u));
            ivec3 parentVoxelPos = octreeVoxelPos / 2;

            float parentValue = texelFetch(sampler3D(densityMapMax, samplerNearest), parentVoxelPos, int(octreeLevel + 1u)).x;
            float parentCellSigmaT = densityToSigma(parentValue);
            parentCellSigmaT = max(parentCellSigmaT, 0.001);

            float parentMeanFreePath = 1.0 / parentCellSigmaT;
            if (parentMeanFreePath > parentCellSize * increaseThreshold) {
                octreeVoxelPos = parentVoxelPos;
                octreeLevel++;
                sigmaTCell = parentCellSigmaT;
            }
        }

        float dist = -log(1.0 - rand(rngState)) / sigmaTCell;
        float step = dist * factor;

        // Step not further than current cell
        ivec3 newVoxelPos;
        float maxStep = rayOctreeT(octreeLevel, octreeVoxelPos, prevSamplePos, ray.dirOS, densityMapSize, newVoxelPos);

        if (maxStep <= step) {
            // Change octree cell
            octreeVoxelPos = newVoxelPos;
            t += maxStep;

            if (isInvalid(octreeVoxelPos, octreeLevel, densityMapSize)) {
                hitInfo.material.color = vec3(i / 300.0);
                return hitInfo;
            }
        } else {
            t += step;

            vec3 samplePos = position + ray.dirOS * t;

            if (!inVolumeBoundsModelSpace(samplePos)) {
                hitInfo.material.color = vec3(i / 300.0);
                return hitInfo;
            }

            vec3 uv = voxelPosToUVW(samplePos);
            float density = textureLod(sampler3D(densityMap, samplerLinear), uv, 0).x;
            float sigma = densityToSigma(density);

            float value01 = sigma / sigmaTCell;

            if (value01 > rand(rngState)) {
                vec3 gradient;
                vec3 normal;
                sampleGradientAndNormal(uv, densityMapSize, gradient, normal);

                hitInfo.didHit = true;
                hitInfo.hitPointOS = samplePos;
                hitInfo.normalOS = normal;
                hitInfo.gradient = gradient;
                hitInfo.material = sampleMaterial(density, gradient);
                return hitInfo;
            }
        }
    }
    hitInfo.debug = true;
    return hitInfo;
}

const uint MaxBounces = 5u;
vec3 trace(vec3 position, Ray ray, inout uint rngState) {
    vec3 throughput = vec3(1.0);
    vec3 incomingLight = vec3(0.0);

    uvec3 densityMapSize = textureSize(sampler3D(densityMap, samplerNearest), 0);
    uint densityMapMips = uint(textureQueryLevels(sampler3D(densityMap, samplerNearest)));

    for (uint i = 0u; i < MaxBounces; i++) {
        HitInfo hit = deltaTrackOctree(position, ray, densityMapSize, densityMapMips, rngState);

        if (!hit.didHit) {
            vec3 dirWS = normalize(mat3(model) * ray.dirOS);
            vec4 skyData = SampleEnvironment(dirWS, ray.type);

            incomingLight = throughput * skyData.rgb;
            continue;
        }

        // Calculate surface/volume scattering probability
        vec3 uv = voxelPosToUVW(hit.hitPointOS);
        float density = textureLod(sampler3D(densityMap, samplerLinear), uv, 0).x;
        float a = densityToSigma(density);

        float pBRDF = a * (1 - exp(-sd * length(hit.gradient)));
        vec2 random;
        random.x = rand(rngState);
        random.y = rand(rngState);

        if (pBRDF > rand(rngState)) {
            // Surface scattering
            if (dot(ray.dirOS, hit.normalOS) > 0) {
                position = hit.hitPointOS;
                continue;
            }

            vec3 nextFactor;
            vec3 nextDir;
            if (rand(rngState) < 2.0 / 3.0) {
                // 2/3 - 1/3 diffuse-specular-split delivered good results

                nextDir = SampleDiffuseMicrofacetBRDF(normalize(-ray.dirOS), normalize(hit.normalOS), hit.material, random, nextFactor);
                ray.type = 1;
                nextFactor *= 3.0 / 2.0;
            } else {
                nextDir = SampleSpecularMicrofacetBRDF(normalize(-ray.dirOS), normalize(hit.normalOS), hit.material, random, nextFactor);
                ray.type = 2;
                nextFactor *= 3.0;
            }
            position = hit.hitPointOS;
            ray.originOS = hit.hitPointOS;
            ray.dirOS = normalize(nextDir);
            throughput *= nextFactor;
        } else {
            // Volumetric scattering
            vec3 nextDir = samplePhaseHG(ray.dirOS, gPhase, random);
            vec3 H = normalize(-ray.dirOS + nextDir);

            position = hit.hitPointOS;
            ray.originOS = hit.hitPointOS;
            ray.dirOS = normalize(nextDir);
            ray.type = 1;
            throughput *= pow(hit.material.color, vec3(0.5)); // pow for better look (reduce color loss)
        }

        // Russian roulette
        if (i > 3u) {
            float pExtinct = clamp(1.0 - max(max(throughput.r, throughput.g), throughput.b), 0.0, 1.0);

            if (rand(rngState) < pExtinct) {
                return vec3(0.0);
            } else {
                throughput /= (1.0 - pExtinct);
            }
        }
    }

    return incomingLight;
}

void main() {
    uvec2 outputTexSize = uvec2(imageSize(outImage));
    uvec2 texCoord = gl_GlobalInvocationID.xy;

    if (any(greaterThanEqual(texCoord, outputTexSize)))
    return;

    vec2 uv = (vec2(texCoord) + 0.5) / vec2(outputTexSize);

    vec2 pixelOffset = vec2(halton(2, 0u) - 0.5, halton(3, 0u) - 0.5) / vec2(outputTexSize);

    // TODO: multiple samples

    // Create seed for random number generator
    uint pixelIndex = texCoord.y * outputTexSize.x + texCoord.x;
    uint rngState = pixelIndex + 0u * 719393u;

    vec2 jitter = randomPointInCircle(rngState) * divergeStrength;
    Ray ray = makeRay(uv, invModel, pixelOffset, jitter);

    vec4 result;
    vec3 hitPoint;
    if (RayBoundingBoxModelSpace(ray, hitPoint)) {
        vec3 color = trace(hitPoint, ray, rngState);
        result = vec4(color, 1);
    } else {
        result = SampleEnvironment(ray.dirWS, 0);
    }

    imageStore(outImage, ivec2(texCoord), result);
}