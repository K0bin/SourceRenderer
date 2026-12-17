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
    vec3 albedo;
    float roughness;
    float metalness;
    float alpha;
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

    vec3 originWorldSpace = camera.position.xyz;
    vec3 directionWorldSpace = normalize(viewPoint - originWorldSpace);

    Ray ray;
    ray.originVolumeSpace = (worldToObjectMat * vec4(originWorldSpace, 1)).xyz;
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

vec3 calculateGradient(vec3 densityMapUV, uvec3 densityMapSize) {
    vec3 normal = vec3(0.0);

    vec3 singlePixel = vec3(1.0) / densityMapSize;
    vec3 singlePixelX = vec3(singlePixel.x, 0, 0);
    vec3 singlePixelY = vec3(0, singlePixel.y, 0);
    vec3 singlePixelZ = vec3(0, 0, singlePixel.z);

    normal.x = textureLod(sampler3D(densityMap, samplerLinear), densityMapUV - singlePixelX, 0).x
    - textureLod(sampler3D(densityMap, samplerLinear), densityMapUV + singlePixelX, 0).x;
    normal.y = textureLod(sampler3D(densityMap, samplerLinear), densityMapUV - singlePixelY, 0).x
    - textureLod(sampler3D(densityMap, samplerLinear), densityMapUV + singlePixelY, 0).x;
    normal.z = textureLod(sampler3D(densityMap, samplerLinear), densityMapUV - singlePixelZ, 0).x
    - textureLod(sampler3D(densityMap, samplerLinear), densityMapUV + singlePixelZ, 0).x;
    return normal;
}

float densityToSigma(float density) {
    float alpha = textureLod(sampler2D(albedoTransferFunction, samplerLinear), vec2(density, 0.5), 0.0).a;
    //alpha = inverseLerp(threshold, 1.0, alpha - threshold);
    return max(alpha * sigmaScale, 0.0000001);
}

RayTracingMaterial sampleMaterial(float density, vec3 gradient) {
    vec4 albedoAndAlpha = textureLod(sampler2D(albedoTransferFunction, samplerLinear), vec2(density, 0.0), 0.0);

    RayTracingMaterial material;
    material.albedo = albedoAndAlpha.rgb;
    material.alpha = albedoAndAlpha.a;
    material.roughness = textureLod(sampler2D(roughnessTransferFunction, samplerLinear), vec2(density, 0.0), 0.0).r;
    material.metalness = textureLod(sampler2D(metalnessTransferFunction, samplerLinear), vec2(density, 0.0), 0.0).r;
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

ivec3 octreeVoxelPosInChild(uint parentOctreeLevel, ivec3 parentVoxelPos, vec3 uv, uvec3 densityMapSize) {
    uvec3 parentDim = mipSize(densityMapSize, parentOctreeLevel + 1u);
    uvec3 childDim = mipSize(densityMapSize, parentOctreeLevel);

    ivec3 childMin = parentVoxelPos * 2;
    ivec3 childMax = min(childMin + 1 + max(ivec3(0), parentVoxelPos - ivec3(parentDim) + 2), ivec3(childDim) - 1);
    return clamp(ivec3(uv * vec3(childDim)), childMin, childMax);
}

float rayOctreeT(uint level, ivec3 currentPos, vec3 position, vec3 directionVolumeSpace, uvec3 densityMapSize, out ivec3 newVoxelPos) {
    newVoxelPos = currentPos;

    // Get the number of cells in the current octree level
    uvec3 dim = mipSize(densityMapSize, level + 1u);

    vec3 cellMinOS = BoxMin + vec3(currentPos) / vec3(dim);
    vec3 cellMaxOS = BoxMin + (vec3(currentPos) + vec3(1.0)) / dim;

    vec3 invDir = 1.0 / directionVolumeSpace;
    vec3 tMin = (cellMinOS - position) * invDir;
    vec3 tMax = (cellMaxOS - position) * invDir;
    vec3 t = max(max(tMin, tMax), vec3(0.0));

    if (t.x <= t.y && t.x <= t.z) {
        newVoxelPos = currentPos + int(sign(directionVolumeSpace.x)) * ivec3(1, 0, 0);
        return t.x;
    } else if (t.y <= t.x && t.y <= t.z) {
        newVoxelPos = currentPos + int(sign(directionVolumeSpace.y)) * ivec3(0, 1, 0);
        return t.y;
    } else if (t.z <= t.y && t.z <= t.x) {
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

vec3 sampleSpecularMicrofacetBRDF(vec3 viewDir, vec3 normal, RayTracingMaterial mat, vec2 random, out vec3 nextFactor) {
    vec3 localHalfway = sampleDirGGX(random, mat.roughness);
    vec3 halfway = getNormalMat(normal) * localHalfway;
    vec3 lightDir = reflect(-viewDir, halfway);

    float g = geometrySmith(normal, viewDir, lightDir, mat.roughness, false);
    vec3 f = fresnelSchlick(max(dot(halfway, viewDir), 0.0), f0);
    float nDotH = max(dot(normal, halfway), 0.0);
    float vDotH = max(dot(viewDir, halfway), 0.0);
    float nDotV = max(dot(normal, viewDir), 0.0);

    vec3 kS = f;
    vec3 specular = (vDotH * g * f) / max(nDotH * nDotV, 0.0001);

    float nDotL = max(dot(normal, lightDir), 0.0);
    nextFactor = specular * nDotL;
    return lightDir;
}

vec3 sampleDiffuseMicrofacetBRDF(vec3 viewDir, vec3 normal, RayTracingMaterial mat, vec2 random, out vec3 nextFactor) {
    vec3 localDiffuseDir = sampleDirCosine(vec2(random.y, random.x));
    vec3 lightDir = getNormalMat(normal) * localDiffuseDir;
    vec3 halfway = normalize(viewDir + lightDir);

    vec3 surfaceF0 = mix(f0, mat.albedo, mat.metalness);
    vec3 f = fresnelSchlick(max(dot(halfway, viewDir), 0.0), surfaceF0);

    vec3 kS = f;
    vec3 kD = vec3(1.0) - kS;
    kD *= 1.0 - mat.metalness;

    float nDotL = max(dot(normal, lightDir), 0.0);
    nextFactor = kD * mat.albedo;
    return lightDir;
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
    HitInfo hitInfo = HitInfo(false, 0.0, vec3(0.0), vec3(0.0), vec3(0.0), RayTracingMaterial(vec3(0.0), 0.0, 0.0, 0.0), false);

    uint octreeLevels = densityMapMips - 1u; // The min/max textures don't have the highest resolution level.

    // Initialize octree variables
    uint octreeLevel = octreeLevels - 1u;

    uvec3 dim = mipSize(densityMapSize, octreeLevel + 1u);
    vec3 uv = volumePosToUVW(position);
    ivec3 octreeVoxelPos = ivec3(uv * dim);

    float t = 0.0;
    vec3 modelScaleWorldSpace = vec3(length(model[0].xyz), length(model[1].xyz), length(model[2].xyz));
    vec3 volumeSizeWorldSpace = modelScaleWorldSpace * vec3(densityMapSize);
    vec3 directionWorldSpace = mat3(model) * (ray.directionVolumeSpace * vec3(densityMapSize));
    float factor = 1.0 / length(directionWorldSpace);

    for (int i = 0; i < MaxSteps; i++) {
        vec3 prevSamplePos = position + ray.directionVolumeSpace * t;
        vec3 prevUV = volumePosToUVW(prevSamplePos);

        ivec3 clampedVoxelPos = clamp(octreeVoxelPos, ivec3(0), ivec3(dim) - ivec3(1));
        float octreeValue = texelFetch(sampler3D(densityMapMax, samplerNearest), clampedVoxelPos, int(octreeLevel)).x;
        float sigmaTCell = densityToSigma(octreeValue);

        float meanFreePath = 1.0 / sigmaTCell;
        vec3 cellSizeWorldSpace = volumeSizeWorldSpace / vec3(mipSize(densityMapSize, octreeLevel + 1u));

        if (octreeLevel > 0u && any(lessThan(vec3(meanFreePath), cellSizeWorldSpace * increaseThreshold))) {
            octreeVoxelPos = octreeVoxelPosInChild(octreeLevel, octreeVoxelPos, prevUV, densityMapSize);
            octreeLevel--;
        } else if (octreeLevel < octreeLevels - 1u) {
            // If octree level < octreeLevels - 1 and level not reduced
            uvec3 parentDim = mipSize(densityMapSize, octreeLevel + 2u);
            vec3 parentCellSizeWorldSpace = volumeSizeWorldSpace / vec3(parentDim);
            ivec3 parentVoxelPos = ivec3(prevUV * parentDim);

            ivec3 clampedParentVoxelPos = clamp(parentVoxelPos, ivec3(0), ivec3(parentDim) - ivec3(1));
            float parentValue = texelFetch(sampler3D(densityMapMax, samplerNearest), clampedParentVoxelPos, int(octreeLevel + 1u)).x;
            float parentCellSigmaT = densityToSigma(parentValue);

            float parentMeanFreePath = 1.0 / parentCellSigmaT;
            if (all(greaterThan(vec3(parentMeanFreePath), parentCellSizeWorldSpace * increaseThreshold))) {
                octreeVoxelPos = parentVoxelPos;
                octreeLevel++;
                sigmaTCell = parentCellSigmaT;
            }
        }

        dim = mipSize(densityMapSize, octreeLevel + 1u);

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
                hitInfo.material.albedo = vec3(i / float(MaxSteps));
                return hitInfo;
            }
        } else {
            t += step;

            vec3 samplePos = position + ray.directionVolumeSpace * t;

            if (!inVolumeBoundsVolumeSpace(samplePos)) {
                hitInfo.material.albedo = vec3(i / float(MaxSteps));
                return hitInfo;
            }

            vec3 sampleUV = volumePosToUVW(samplePos);
            float density = textureLod(sampler3D(densityMap, samplerLinear), sampleUV, 0.0).x;
            float sigma = densityToSigma(density);

            float value01 = sigma / sigmaTCell;

            if (value01 > rand(rngState) && density >= threshold) {
                vec3 gradient = calculateGradient(sampleUV, densityMapSize);
                vec3 normal = normalize(gradient);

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
    vec3 invDensityMapSize = 1.0 / vec3(densityMapSize);

    for (uint i = 0u; i < MaxBounces; i++) {
        HitInfo hit = deltaTrackOctree(position, ray, densityMapSize, densityMapMips, rngState);

        if (!hit.didHit) {
            vec4 skyData = sampleEnvironment(ray.directionWorldSpace, ray.type);

            incomingLight = throughput * skyData.rgb;
            break;
        }

        vec3 normalWorldSpace = normalize(transpose(mat3(invModel)) * (hit.normalVolumeSpace * vec3(densityMapSize)));

        // Calculate surface/volume scattering probability
        vec3 uv = volumePosToUVW(hit.hitPointVolumeSpace);
        float density = textureLod(sampler3D(densityMap, samplerLinear), uv, 0).x;

        float a = textureLod(sampler2D(albedoTransferFunction, samplerLinear), vec2(density, 0.5), 0.0).a;
        a = max(0.0000001, a);

        float pBRDF = a * (1.0 - exp(-sd * length(hit.gradient)));
        vec2 random = vec2(rand(rngState), rand(rngState));

        if (pBRDF > rand(rngState)) {
            // Surface scattering
            if (dot(ray.directionWorldSpace, normalWorldSpace) > 0.0) {
                position = hit.hitPointVolumeSpace;
                continue;
            }

            vec3 nextFactor;
            vec3 nextDirectionWorldSpace;
            if (rand(rngState) < 2.0 / 3.0) {
                nextDirectionWorldSpace = sampleDiffuseMicrofacetBRDF(-ray.directionWorldSpace, normalWorldSpace, hit.material, random, nextFactor);
                ray.type = RayTypeDiffuse;
                nextFactor *= 3.0 / 2.0;
            } else {
                nextDirectionWorldSpace = sampleSpecularMicrofacetBRDF(-ray.directionWorldSpace, normalWorldSpace, hit.material, random, nextFactor);
                ray.type = RayTypeSpecular;
                nextFactor *= 3.0;
            }
            position = hit.hitPointVolumeSpace;
            ray.directionWorldSpace = nextDirectionWorldSpace;
            ray.directionVolumeSpace = normalize((mat3(invModel) * nextDirectionWorldSpace) * invDensityMapSize);
            throughput *= nextFactor;
        } else {
            // Volumetric scattering
            vec3 nextDirectionWorldSpace = samplePhaseHG(ray.directionWorldSpace, gPhase, random);

            position = hit.hitPointVolumeSpace;
            ray.directionWorldSpace = nextDirectionWorldSpace;
            ray.directionVolumeSpace = normalize((mat3(invModel) * nextDirectionWorldSpace) * invDensityMapSize);
            ray.type = RayTypeDiffuse;
            throughput *= pow(hit.material.albedo, vec3(0.5)); // pow for better look (reduce color loss)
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
    Ray ray = makeRay(uv, translationMat(vec3(-0.5)) * scalingMat(vec3(1.0) / vec3(densityMapSize)) * invModel, pixelOffset, jitter);

    vec4 result;
    vec3 hitPoint;
    float accumulationFactor;
    if (rayIntersectsBoundingBoxVolumeSpace(ray, hitPoint)) {
        vec3 color = trace(hitPoint, ray, rngState);
        result = vec4(color, 1);
        accumulationFactor = 0.01;
    } else {
        result = sampleEnvironment(ray.directionWorldSpace, RayTypeDirect);
        accumulationFactor = 0.1;
    }

    vec4 historyColor = textureLod(sampler2D(history, samplerLinear), uv, 0);
    result = mix(historyColor, result, accumulationFactor);

    imageStore(outImage, ivec2(texCoord), result);
}