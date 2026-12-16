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
    float threshold;
    uint frameId;
    float sigmaScale;
};

layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 0) uniform texture3D densityMap;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 1) uniform texture2D albedoTransferFunction;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 2) uniform texture2D roughnessTransferFunction;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 3) uniform texture2D metalnessTransferFunction;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 4) uniform textureCube envMapDiffuse;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 5) uniform textureCube envMapSpecular;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 6, rgba16f) uniform writeonly image2D outImage;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 7) uniform texture3D densityMapMax;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 8) uniform texture3D densityMapMin;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 9) uniform sampler envMapSampler;
layout (set = DESCRIPTOR_SET_VERY_FREQUENT, binding = 10) uniform texture2D history;

struct Ray {
    vec3 originVolumeSpace;
    vec3 directionVolumeSpace;
    vec3 directionWorldSpace;
    uint type;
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
    vec3 hitPointVolumeSpace;
    vec3 normalVolumeSpace;
    vec3 gradient;
    RayTracingMaterial material;
    bool debug;
};

const vec3 BoxMin = vec3(-0.5, -0.5, -0.5);
const vec3 BoxMax = vec3(0.5, 0.5, 0.5);
const float SmallOffset = 0.000;

const uint RayTypeDirect = 0u;
const uint RayTypeDiffuse = 1u;
const uint RayTypeSpecular = 2u;

bool inVolumeBoundsVolumeSpace(vec3 positionVolumeSpace) {
    return all(greaterThanEqual(positionVolumeSpace, BoxMin)) && all(lessThan(positionVolumeSpace, BoxMax));
}

// Returns the volume coords in range [0, 1].
vec3 volumePosToUVW(vec3 positionVolumeSpace) {
    return inverseLerp(BoxMin, BoxMax, positionVolumeSpace);
}

Ray makeRay(vec2 screenUV, mat4 worldToObjectMat, vec2 pixelOffset) {
    vec3 viewParams = vec3(2.0 / camera.proj[0][0], -2.0 / camera.proj[1][1], 1.0);
    vec3 viewPointLocal = vec3(screenUV - 0.5 + pixelOffset, 1) * viewParams;
    vec3 viewPoint = (camera.invView * vec4(viewPointLocal, 1)).xyz;

    vec3 originWS = camera.position.xyz;
    vec3 directionWorldSpace = normalize(viewPoint - originWS);

    Ray ray;
    ray.originVolumeSpace = (worldToObjectMat * vec4(originWS, 1)).xyz;
    ray.directionVolumeSpace = normalize(mat3(worldToObjectMat) * directionWorldSpace);
    ray.directionWorldSpace = directionWorldSpace;
    ray.type = RayTypeDirect;
    return ray;
}

Ray makeRay(vec2 screenUV, mat4 worldToObjectMat, vec2 pixelOffset, vec2 jitter) {
    vec3 viewParams = vec3(2.0 / camera.proj[0][0], -2.0 / camera.proj[1][1], 1.0);
    vec3 viewPointLocal = vec3(screenUV - 0.5 + pixelOffset, 1) * viewParams;
    vec3 viewPoint = (camera.invView * vec4(viewPointLocal, 1.0)).xyz;

    // Jitter ray origin
    vec3 camRight = camera.invView[0].xyz;
    vec3 camUp = camera.invView[1].xyz;
    vec3 originWS = camera.position.xyz + camRight * jitter.x + camUp * jitter.y;
    vec3 directionWorldSpace = normalize(viewPoint - originWS);

    Ray ray;
    ray.originVolumeSpace = (worldToObjectMat * vec4(originWS, 1)).xyz;
    ray.directionVolumeSpace = normalize(mat3(worldToObjectMat) * directionWorldSpace);
    ray.directionWorldSpace = directionWorldSpace;
    ray.type = RayTypeDirect;
    return ray;
}

Ray makeRay(vec2 screenUV, mat4 worldToObjectMat) {
    return makeRay(screenUV, worldToObjectMat, vec2(0, 0));
}

bool rayIntersectsBoundingBoxVolumeSpace(Ray ray, out vec3 hitPoint) {
    // Return hit when ray origin is in bounds
    if (inVolumeBoundsVolumeSpace(ray.originVolumeSpace)) {
        hitPoint = ray.originVolumeSpace;
        return true;
    }

    vec3 invDir = 1.0 / ray.directionVolumeSpace;
    vec3 tMin = (BoxMin - ray.originVolumeSpace) * invDir;
    vec3 tMax = (BoxMax - ray.originVolumeSpace) * invDir;
    vec3 t1 = min(tMin, tMax);
    vec3 t2 = max(tMin, tMax);
    float tNear = max(max(t1.x, t1.y), t1.z);
    float tFar = min(min(t2.x, t2.y), t2.z);

    if (tNear >= 0) {
        bool didHit = tNear <= tFar;
        hitPoint = ray.originVolumeSpace + ray.directionVolumeSpace * (tNear + SmallOffset); // Push the position inside the box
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
    //float alpha = density;
    //alpha = max((density - threshold), 0.0) / (1.0 - threshold);
    return max(alpha * sigmaScale, 0.0000001);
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

bool isInvalid(ivec3 octreeVoxelPos, uint octreeLevel, uvec3 densityMapSize) {
    uvec3 dim = ivec3(mipSize(densityMapSize, octreeLevel + 1u));
    return any(greaterThanEqual(octreeVoxelPos, dim)) || any(lessThan(octreeVoxelPos, ivec3(0)));
}

// parentLevel is the coarser level, the child is on parentLevel - 1.
ivec3 octreeVoxelPosInChild(uint parentOctreeLevel, ivec3 parentVoxelPos, vec3 uv, uvec3 densityMapSize) {
    uvec3 parentDim = mipSize(densityMapSize, parentOctreeLevel + 1u);
    uvec3 childDim = mipSize(densityMapSize, parentOctreeLevel);
    vec3 innerBorder01 = ((vec3(parentVoxelPos) + vec3(0.5, 0.5, 0.5)) / vec3(parentDim));

    ivec3 offset = ivec3(0);
    offset.x = (uv.x > innerBorder01.x) ? 1 : 0;
    offset.y = (uv.y > innerBorder01.y) ? 1 : 0;
    offset.z = (uv.z > innerBorder01.z) ? 1 : 0;

    ivec3 scale = ivec3(childDim / parentDim);
    return parentVoxelPos * scale + offset * (scale - 1);
}

float rayOctreeT(uint level, ivec3 currentPos, vec3 position, vec3 directionVolumeSpace, uvec3 densityMapSize, out ivec3 newVoxelPos) {
    newVoxelPos = currentPos;

    // Get the number of cells in the current octree level
    uvec3 dim = mipSize(densityMapSize, level + 1u);

    // Get cell min and max in OS from the cell id [0, dim] => [-0.5, 0.5]
    vec3 cellMinOS = BoxMin + (vec3(currentPos) / vec3(dim));
    vec3 cellMaxOS = BoxMin + ((vec3(currentPos) + vec3(1, 1, 1)) / vec3(dim));

    vec3 cellBorder = vec3(0.0);
    cellBorder.x = (directionVolumeSpace.x > 0) ? cellMaxOS.x : cellMinOS.x;
    cellBorder.y = (directionVolumeSpace.y > 0) ? cellMaxOS.y : cellMinOS.y;
    cellBorder.z = (directionVolumeSpace.z > 0) ? cellMaxOS.z : cellMinOS.z;

    vec3 invDir = 1.0 / directionVolumeSpace;
    vec3 t = (cellBorder - position) * invDir;

    // TODO control if t is positive
    if (t.x < t.y && t.x < t.z) {
        newVoxelPos = currentPos + int(sign(directionVolumeSpace.x)) * ivec3(1, 0, 0);
        return t.x;
    } else if (t.y < t.x && t.y < t.z) {
        newVoxelPos = currentPos + int(sign(directionVolumeSpace.y)) * ivec3(0, 1, 0);
        return t.y;
    } else if (t.z < t.y && t.z < t.x) {
        newVoxelPos = currentPos + int(sign(directionVolumeSpace.z)) * ivec3(0, 0, 1);
        return t.z;
    }
    return t.x;
}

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

float disneyDiffuseFactor(float NoV, float NoL, float VoH, float roughness) {
    float alpha = roughness * roughness;
    float FD90 = 0.5 + 2.0 * alpha * VoH * VoH;
    float F_in = fresnelSchlick90(NoL, 1.0, FD90);
    float F_out = fresnelSchlick90(NoV, 1.0, FD90);
    return F_in * F_out;
}

vec3 sampleSpecularMicrofacetBRDF(in vec3 V, in vec3 N, in RayTracingMaterial mat, in vec2 random, out vec3 nextFactor) {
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

vec3 sampleDiffuseMicrofacetBRDF(in vec3 V, in vec3 N, in RayTracingMaterial mat, in vec2 random, out vec3 nextFactor) {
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

mat3 angleAxis3x3(float angle, vec3 axis) {
    float c = cos(angle);
    float s = sin(angle);

    float t = 1 - c;
    float x = axis.x;
    float y = axis.y;
    float z = axis.z;

    return transpose(mat3(
            t * x * x + c, t * x * y - s * z, t * x * z + s * y,
            t * x * y + s * z, t * y * y + c, t * y * z - s * x,
            t * x * z - s * y, t * y * z + s * x, t * z * z + c
    ));
}

vec4 sampleEnvironment(vec3 directionWorldSpace, uint rayType) {
    vec4 skyData;
    if (rayType == RayTypeDirect) {
        // From camera
        skyData = textureLod(samplerCube(envMapSpecular, envMapSampler), directionWorldSpace, 0.0);

        // Clamp to prevent fireflys when a ray randomly passes through the volume
        skyData = clamp(skyData, 0.0, 2.0);
    } else if (rayType == RayTypeDiffuse) {
        // Diffuse bounce
        skyData = textureLod(samplerCube(envMapDiffuse, envMapSampler), directionWorldSpace, 0.0);
    } else if (rayType == RayTypeSpecular) {
        // Specular bounce
        skyData = textureLod(samplerCube(envMapSpecular, envMapSampler), directionWorldSpace, 0.0);
    }

    return skyData;
}

const uint MaxSteps = 300u;
HitInfo deltaTrackOctree(vec3 position, Ray ray, uvec3 densityMapSize, uint densityMapMips, inout uint rngState) {
    HitInfo hitInfo = HitInfo(false, 0.0, vec3(0.0), vec3(0.0), vec3(0.0), RayTracingMaterial(vec3(0.0), 0.0, 0.0, 0.0, 0.0), false);

    uint octreeLevels = densityMapMips - 1u; // The min/max textures don't have the highest resolution level.

    // Initialize octree variables
    uint octreeLevel = octreeLevels - 1u;

    uvec3 dim = mipSize(densityMapSize, octreeLevel + 1u);
    vec3 uv = volumePosToUVW(position);
    ivec3 octreeVoxelPos = ivec3(uv * dim);

    float t = 0.0;
    vec3 modelScaleWorldSpace = vec3(length(model[0].xyz), length(model[1].xyz), length(model[2].xyz));
    vec3 directionWorldSpace = mat3(model) * (ray.directionVolumeSpace * vec3(densityMapSize));
    float factor = 1.0 / length(directionWorldSpace);

    for (int i = 0; i < MaxSteps; i++) {
        vec3 prevSamplePos = position + ray.directionVolumeSpace * t;
        vec3 prevUV = volumePosToUVW(prevSamplePos);

        float octreeValue = texelFetch(sampler3D(densityMapMax, samplerNearest), octreeVoxelPos, int(octreeLevel)).x;
        float sigmaTCell = densityToSigma(octreeValue);

        float meanFreePath = 1.0 / sigmaTCell;
        vec3 cellSizeWorldSpace = (1.0 / vec3(mipSize(densityMapSize, octreeLevel + 1u))) * modelScaleWorldSpace;

        if (octreeLevel > 0u && any(lessThan(vec3(meanFreePath), cellSizeWorldSpace * increaseThreshold))) {
            octreeVoxelPos = octreeVoxelPosInChild(octreeLevel, octreeVoxelPos, prevUV, densityMapSize);
            octreeLevel--;
        } else if (octreeLevel < octreeLevels - 1u) {
            // If octree level < octreeLevels - 1 and level not reduced
            uvec3 parentDim = mipSize(densityMapSize, octreeLevel + 2u);
            vec3 parentcellSizeWorldSpace = (1.0 / vec3(parentDim)) * modelScaleWorldSpace;
            ivec3 parentVoxelPos = min(octreeVoxelPos / 2, ivec3(parentDim) - 1);

            float parentValue = texelFetch(sampler3D(densityMapMax, samplerNearest), parentVoxelPos, int(octreeLevel + 1u)).x;
            float parentCellSigmaT = densityToSigma(parentValue);

            float parentMeanFreePath = 1.0 / parentCellSigmaT;
            if (all(greaterThan(vec3(parentMeanFreePath), parentcellSizeWorldSpace * increaseThreshold))) {
                octreeVoxelPos = parentVoxelPos;
                octreeLevel++;
                sigmaTCell = parentCellSigmaT;
            }
        }

        float dist = -log(1.0 - rand(rngState)) / sigmaTCell;
        float step = dist * factor;

        // Step not further than current cell
        ivec3 newVoxelPos;
        float maxStep = rayOctreeT(octreeLevel, octreeVoxelPos, prevSamplePos, ray.directionVolumeSpace, densityMapSize, newVoxelPos);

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

            vec3 samplePos = position + ray.directionVolumeSpace * t;

            if (!inVolumeBoundsVolumeSpace(samplePos)) {
                hitInfo.material.color = vec3(i / 300.0);
                return hitInfo;
            }

            vec3 uv = volumePosToUVW(samplePos);
            float density = textureLod(sampler3D(densityMap, samplerLinear), uv, 0).x;
            float sigma = densityToSigma(density);

            float value01 = sigma / sigmaTCell;

            if (value01 > rand(rngState) && value01 < 0.999 && density >= threshold) {
                vec3 gradient;
                vec3 normal;
                sampleGradientAndNormal(uv, densityMapSize, gradient, normal);

                hitInfo.didHit = true;
                hitInfo.hitPointVolumeSpace = samplePos;
                hitInfo.normalVolumeSpace = normal;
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
            vec3 directionWorldSpace = normalize(mat3(model) * (ray.directionVolumeSpace * vec3(densityMapSize)));
            vec4 skyData = sampleEnvironment(directionWorldSpace, ray.type);

            incomingLight = throughput * skyData.rgb;
            break;
        }

        // Calculate surface/volume scattering probability
        vec3 uv = volumePosToUVW(hit.hitPointVolumeSpace);
        float density = textureLod(sampler3D(densityMap, samplerLinear), uv, 0).x;

        float a = textureLod(sampler2D(albedoTransferFunction, samplerLinear), vec2(density, 0.5), 0.0).a;
        a = max(0.0000001, a);
        // TODO: kinda need to use the same value as sigma here for things to make sense

        float pBRDF = a * (1 - exp(-sd * length(hit.gradient)));
        vec2 random;
        random.x = rand(rngState);
        random.y = rand(rngState);

        if (pBRDF > rand(rngState)) {
            // Surface scattering
            if (dot(ray.directionVolumeSpace, hit.normalVolumeSpace) > 0) {
                position = hit.hitPointVolumeSpace;
                continue;
            }

            vec3 nextFactor;
            vec3 nextDir;
            if (rand(rngState) < 2.0 / 3.0) {
                // 2/3 - 1/3 diffuse-specular-split delivered good results

                nextDir = sampleDiffuseMicrofacetBRDF(normalize(-ray.directionVolumeSpace), normalize(hit.normalVolumeSpace), hit.material, random, nextFactor);
                ray.type = RayTypeDiffuse;
                nextFactor *= 3.0 / 2.0;
            } else {
                nextDir = sampleSpecularMicrofacetBRDF(normalize(-ray.directionVolumeSpace), normalize(hit.normalVolumeSpace), hit.material, random, nextFactor);
                ray.type = RayTypeSpecular;
                nextFactor *= 3.0;
            }
            position = hit.hitPointVolumeSpace;
            ray.directionVolumeSpace = normalize(nextDir);
            throughput *= nextFactor;
        } else {
            // Volumetric scattering
            vec3 nextDir = samplePhaseHG(ray.directionVolumeSpace, gPhase, random);

            position = hit.hitPointVolumeSpace;
            ray.directionVolumeSpace = normalize(nextDir);
            ray.type = RayTypeDiffuse;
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

    // TODO: multiple samples

    vec4 color = vec4(0.0, 0.0, 0.0, 0.0);
    vec2 pixelOffset = vec2(halton(2, frameId) - 0.5, halton(3, frameId) - 0.5) / vec2(outputTexSize);

    // Create seed for random number generator
    uint pixelIndex = texCoord.y * outputTexSize.x + texCoord.x;
    uint rngState = pixelIndex + frameId * 719393u;

    uvec3 densityMapSize = textureSize(sampler3D(densityMap, samplerNearest), 0);
    vec2 jitter = randomPointInCircle(rngState) * divergeStrength;
    // idk why 2.0 / densityMapSize, it was twice as large as the rasterized one
    Ray ray = makeRay(uv, translationMat(vec3(-0.5)) * scalingMat(vec3(2.0) / vec3(densityMapSize)) * invModel, pixelOffset, jitter);

    vec4 result;
    vec3 hitPoint;
    if (rayIntersectsBoundingBoxVolumeSpace(ray, hitPoint)) {
        vec3 color = trace(hitPoint, ray, rngState);
        result = vec4(color, 1);
    } else {
        result = sampleEnvironment(ray.directionWorldSpace, RayTypeDirect);
    }

    vec4 historyColor = textureLod(sampler2D(history, samplerLinear), uv, 0);
    result = mix(historyColor, result, 0.01);

    imageStore(outImage, ivec2(texCoord), result);
}