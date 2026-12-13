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

// Port of the HLSL "CinematicRendering" delta tracker (octree-accelerated, surface + volume scattering).
// Octree = max-reduced mip chain of the density texture (level 0 = coarsest = last mip, finest = mip 0).

// Port of https://github.com/lenniuhr/CinematicVRT to act as a reference

layout (local_size_x = 8, local_size_y = 8, local_size_z = 1) in;

layout (push_constant, std430) uniform Params {
    mat4 model;            // volume local ([0,1]^3) -> world
    mat4 invModel;         // world -> volume local
    vec3 f0;
    float sd;              // surface-scattering strength (HLSL _SD)
    float gPhase;          // Henyey-Greenstein g
    float increaseThreshold;
    float divergeStrength;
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

bool InVolumeBoundsOS(vec3 positionOS) {
    return positionOS.x > BoxMin.x && positionOS.y > BoxMin.y && positionOS.z > BoxMin.z
    && positionOS.x < BoxMax.x && positionOS.y < BoxMax.y && positionOS.z < BoxMax.z;
}

float inverseLerp(float a, float b, float v) {
    return (v - a) / (b - a);
}
vec3 inverseLerp(vec3 a, vec3 b, vec3 v) {
    return (v - a) / (b - a);
}

// Returns the volume coords in range [0, 1].
vec3 GetVolumeCoords(vec3 positionOS) {
    return inverseLerp(BoxMin, BoxMax, positionOS);
}

vec3 VolumeCoordsToOS(vec3 uv) {
    return mix(BoxMin, BoxMax, uv);
}

Ray GetRay(vec2 screenUV, mat4 worldToObjectMat, vec2 pixelOffset) {
    vec3 viewPointLocal = vec3(screenUV - 0.5 + pixelOffset, 1) * _ViewParams;
    vec3 viewPoint = (model * vec4(viewPointLocal, 1)).xyz;

    vec3 originWS = camera.position.xyz;
    vec3 dirWS = normalize(viewPoint - originWS);

    Ray ray;
    ray.originOS = (worldToObjectMat * vec4(originWS, 1)).xyz;
    ray.dirOS = normalize(mat3(worldToObjectMat), dirWS);
    ray.dirWS = dirWS;
    ray.type = 0;
    return ray;
}

Ray GetRay(vec2 screenUV, mat4 worldToObjectMat, vec2 pixelOffset, vec2 jitter) {
    vec3 viewPointLocal = vec3(screenUV - 0.5 + pixelOffset, 1) * _ViewParams;
    vec3 viewPoint = (model * vec4(viewPointLocal, 1.0)).xyz;

    // Jitter ray origin
    vec3 camRight = camera.invView._m00_m10_m20;
    vec3 camUp = camera.invView._m01_m11_m21;
    vec3 originWS = camera.position.xyz + camRight * jitter.x + camUp * jitter.y;
    vec3 dirWS = normalize(viewPoint - originWS);

    Ray ray;
    ray.originOS = (worldToObjectMat * vec4(originWS, 1)).xyz;
    ray.dirOS = normalize(mat3(worldToObjectMat) * dirWS);
    ray.dirWS = dirWS;
    ray.type = 0;
    return ray;
}

Ray GetRay(vec2 screenUV, vec4x4 worldToObjectMat) {
    return GetRay(screenUV, worldToObjectMat, vec2(0, 0));
}

bool RayBoundingBoxOS(Ray ray, out vec3 hitPoint) {
    // Return hit when ray origin is in bounds
    if (InVolumeBoundsOS(ray.originOS)) {
        hitPoint = ray.originOS;
        return true;
    }

    vec3 invDir = 1 / ray.dirOS;
    vec3 tMin = (BOX_MIN - ray.originOS) * invDir;
    vec3 tMax = (BOX_MAX - ray.originOS) * invDir;
    vec3 t1 = min(tMin, tMax);
    vec3 t2 = max(tMin, tMax);
    float tNear = max(max(t1.x, t1.y), t1.z);
    float tFar = min(min(t2.x, t2.y), t2.z);

    if (tNear >= 0) {
        bool didHit = tNear <= tFar;
        hitPoint = ray.originOS + ray.dirOS * (tNear + SMALL_OFFSET); // Push the position inside the box
        return didHit;
    }
    return false;
}


const uint MaxSteps = 300u;
HitInfo DeltaTrackOctree(vec3 position, Ray ray, inout uint rngState) {
    HitInfo hitInfo = HitInfo(false, vec3(0.0), vec3(0.0), vec3(0.0), Material(vec3(0.0), 0.0, 0.0), false);

    vec3 uv = GetVolumeCoords(position);

    uint octreeLevels = uint(textureQueryLevels(sampler3D(densityMapMax, samplerNearest)));

    // Initialize octree variables
    uint octreeLevel = octreeLevels - 1u;

    float t = 0.0;
    vec3 dirWS = mat3(model) * ray.dirOS;
    float factor = 1.0 / length(dirWS);

    for (int i = 0; i < MaxSteps; i++) {
        vec3 prevSamplePos = position + ray.dirOS * t;
        vec3 prevUV = GetVolumeCoords(prevSamplePos);

        float octreeValue = texelFetch(sampler3D(densityMapMax, samplerNearest), position, int(octreeLevel));
        float sigmaTCell = DensityToSigma(octreeValue);

        float meanFreePath = 1.0 / sigmaTCell;
        float cellSize = 1.0 / float(1u << octreeLevel);

        if (octreeLevel > 0u && meanFreePath < cellSize * increaseThreshold) {
            octreeId = GetChildOctreeId(octreeLevel, octreeId, prevUV);
            octreeLevel--;
        } else if (octreeLevel < octreeLevels - 1u) {
            // If octree level < octreeLevels - 1 and level not reduced
            float parentCellSize = 1.0 / float(1u << (octreeLevel + 1u));
            uvec3 parentId = floor(octreeId / 2);

            float parentValue = texelFetch(sampler3D(densityMapMax, samplerNearest), parentId, int(octreeLevel + 1u)).x;
            float parentCellSigmaT = DensityToSigma(parentValue);
            parentCellSigmaT = max(parentCellSigmaT, 0.001);

            float parentMeanFreePath = 1.0 / parentCellSigmaT;
            if (parentMeanFreePath > parentCellSize * increaseThreshold) {
                octreeId = parentId;
                octreeLevel++;
                sigmaTCell = parentCellSigmaT;
            }
        }

        float dist = -log(1.0 - RandomValue(rngState)) / sigmaTCell;
        float step = dist * factor;

        // Step not further than current cell
        vec3 newId;
        vec3 newPos;
        float maxStep = RayOctreeT(octreeLevel, octreeId, prevSamplePos, ray.dirOS, newId, newPos);

        if (maxStep <= step) {
            // Change octree cell
            octreeId = ivec3(newId);
            t += maxStep;

            if (IsInvalid(octreeLevel, octreeId)) {
                hitInfo.material.color = vec3(i / 300.0);
                return hitInfo;
            }
        } else {
            t += step;

            vec3 samplePos = position + ray.dirOS * t;

            if (!InVolumeBoundsOS(samplePos)) {
                hitInfo.material.color = vec3(i / 300.0);
                return hitInfo;
            }

            vec3 uv = GetVolumeCoords(samplePos);
            float density = SampleDensity(uv);
            float sigma = DensityToSigma(density);

            float value01 = sigma / sigmaTCell;

            if (value01 > RandomValue(rngState)) {
                vec3 gradient;
                vec3 normal;
                SampleGradientAndNormal(uv, gradient, normal);

                hitInfo.didHit = true;
                hitInfo.hitPointOS = samplePos;
                hitInfo.normalOS = normal;
                hitInfo.gradient = gradient;
                hitInfo.material = SampleMaterial(density, gradient);
                return hitInfo;
            }
        }
    }
    hitInfo.debug = true;
    return hitInfo;
}

const uint MaxBounces = 5u;
vec3 Trace(vec3 position, Ray ray, inout uint rngState) {
    vec3 throughput = vec3(1.0);
    vec3 incomingLight = vec3(0.0);

    for (uint i = 0u; i < MaxBounces; i++) {
        HitInfo hit = DeltaTrackOctree(position, ray, rngState);

        if (!hit.didHit) {
            vec3 dirWS = normalize(mat3(model) * ray.dirOS);
            vec4 skyData = SampleEnvironment(dirWS, ray.type);

            return incomingLight = throughput * skyData.rgb;
        }

        // Calculate surface/volume scattering probability
        vec3 uv = GetVolumeCoords(hit.hitPointOS);
        float density = SampleDensity(uv);
        float sigma = DensityToSigma(density);
        float a = sigma / _SigmaS;

        float pBRDF = a * (1 - exp(-sd * length(hit.gradient)));
        vec2 random = vec2(RandomValue(rngState), RandomValue(rngState));

        if (pBRDF > RandomValue(rngState)) {
            // Surface scattering
            if (dot(ray.dirOS, hit.normalOS) > 0) {
                position = hit.hitPointOS;
                continue;
            }

            vec3 nextFactor;
            vec3 nextDir;
            if (RandomValue(rngState) < 2.0 / 3.0) {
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

            if (RandomValue(rngState) < pExtinct) {
                return vec3(0.0);
            } else {
                throughput /= (1.0 - pExtinct);
            }
        }
    }

    return vec3(0.0);
}

void main() {
    uvec2 outputTexSize = uvec2(imageSize(outImage));
    uvec2 texCoord = gl_GlobalInvocationID.xy;

    if (any(greaterThanEqual(texCoord, outputTexSize)))
        return;

    vec2 uv = (vec2(texCoord) + 0.5) / vec2(outputTexSize);

    vec2 pixelOffset = vec2(Halton(2, _FrameID) - 0.5, Halton(3, _FrameID) - 0.5) / vec2(outputTexSize);

    // Create seed for random number generator
    uint pixelIndex = texCoord.y * outputTexSize.x + texCoord.x;
    uint rngState = pixelIndex + _FrameID * 719393u;

    vec2 jitter = RandomPointInCircle(rngState) * divergeStrength;
    Ray ray = GetRay(uv, invModel, pixelOffset, jitter);

    vec4 result;
    vec3 hitPoint;
    if (RayBoundingBoxOS(ray, hitPoint)) {
        vec3 color = Trace(hitPoint, ray, rngState);
        result = vec4(color, 1);
    } else {
        result = SampleEnvironment(ray.dirWS, 0);
    }

    imageStore(outImage, ivec2(texCoord), result);
}
