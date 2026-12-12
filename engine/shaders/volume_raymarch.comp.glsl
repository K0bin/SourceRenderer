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

layout (set = DESCRIPTOR_SET_FREQUENT, binding = 0) uniform texture3D densityMap; // mips store MAX density
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 1) uniform texture2D albedoTransferFunction;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 2) uniform texture2D roughnessTransferFunction;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 3) uniform texture2D metalnessTransferFunction;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 4) uniform textureCube envMapDiffuse;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 5) uniform textureCube envMapSpecular;
layout (set = DESCRIPTOR_SET_FREQUENT, binding = 6, rgba32f) uniform writeonly image2D outImage;

const int  MAX_STEPS    = 300;
const int  OCTREE_LEVELS = 8;   // levels 0..7
const uint RAY_PRIMARY = 0u, RAY_DIFFUSE = 1u, RAY_SPECULAR = 2u;

float rand() {
    rngState = rngState * 747796405u + 2891336453u;
    uint w = ((rngState >> ((rngState >> 28u) + 4u)) ^ rngState) * 277803737u;
    return float((w >> 22u) ^ w) / 4294967295.0;
}
vec2 rand2() { float a = rand(); return vec2(a, rand()); }

vec2 randomInCircle() {
    float a = TwoPI * rand();
    return sqrt(rand()) * vec2(cos(a), sin(a));
}

struct Material { vec3 color; float roughness; float metalness; };

struct HitInfo {
    bool didHit;
    vec3 hitPointOS;
    vec3 normalOS;
    vec3 gradient;
    Material material;
    bool debug;
};

int maxMip() { return textureQueryLevels(sampler3D(densityMap, samplerNearest)) - 1; }
int levelToMip(int level) { return max(maxMip() - level, 0); }

float inverseLerp(float a, float b, float v) {
    return (v - a) / (b - a);
}

float densityToSigma(float density) {
    float density01 = clamp(inverseLerp(minDensity, maxDensity, density), 0.0, 1.0);
    float alpha = textureLod(sampler2D(albedoTransferFunction, samplerLinear), vec2(density01, 0.5), 0.0).a;
    return max(alpha, 1e-7);
}

float sampleDensity(vec3 uv) {
    return textureLod(sampler3D(densityMap, samplerLinear), uv, 0.0).x;
}

float octreeValue(int level, ivec3 id) {
    return texelFetch(sampler3D(densityMap, samplerNearest), id, levelToMip(level)).x;
}

float cellSize(int level) { return 1.0 / float(1 << level); }

bool invalidCell(int level, ivec3 id) {
    return any(lessThan(id, ivec3(0))) || any(greaterThanEqual(id, ivec3(1 << level)));
}

ivec3 octreeId(int level, vec3 uv) { return ivec3(floor(uv * float(1 << level))); }

ivec3 childId(int level, ivec3 id, vec3 uv) {
    // pick the child containing uv
    return octreeId(level + 1, uv);
}

// Distance along the ray until it leaves the given cell; also returns the neighbouring cell id.
float rayCellExit(int level, ivec3 id, vec3 pos, vec3 dir, out ivec3 nextId) {
    float n = float(1 << level);
    vec3 bmin = vec3(id) / n;
    vec3 bmax = (vec3(id) + 1.0) / n;
    vec3 invDir = 1.0 / dir;
    vec3 t1 = (bmin - pos) * invDir;
    vec3 t2 = (bmax - pos) * invDir;
    vec3 tFar = max(t1, t2);
    float tExit = min(tFar.x, min(tFar.y, tFar.z));
    vec3 stepDir = sign(dir);
    nextId = id;
    if (tFar.x <= tExit) nextId.x += int(stepDir.x);
    if (tFar.y <= tExit) nextId.y += int(stepDir.y);
    if (tFar.z <= tExit) nextId.z += int(stepDir.z);
    return max(tExit, 0.0);
}

bool inVolume(vec3 uv) { return all(greaterThanEqual(uv, vec3(0.0))) && all(lessThanEqual(uv, vec3(1.0))); }

vec3 calculateGradient(vec3 uv) {
    vec3 px = 1.0 / vec3(textureSize(sampler3D(densityMap, samplerNearest), 0));
    vec3 g;
    g.x = textureLod(sampler3D(densityMap, samplerLinear), uv - vec3(px.x, 0, 0), 0.0).x
        - textureLod(sampler3D(densityMap, samplerLinear), uv + vec3(px.x, 0, 0), 0.0).x;
    g.y = textureLod(sampler3D(densityMap, samplerLinear), uv - vec3(0, px.y, 0), 0.0).x
        - textureLod(sampler3D(densityMap, samplerLinear), uv + vec3(0, px.y, 0), 0.0).x;
    g.z = textureLod(sampler3D(densityMap, samplerLinear), uv - vec3(0, 0, px.z), 0.0).x
        - textureLod(sampler3D(densityMap, samplerLinear), uv + vec3(0, 0, px.z), 0.0).x;
    return g;
}

Material sampleMaterial(float density) {
    Material m;
    vec2 tc = vec2(density, 0.0);
    m.color     = texture(sampler2D(albedoTransferFunction, samplerLinear), tc).rgb;
    m.roughness = texture(sampler2D(roughnessTransferFunction, samplerLinear), tc).r;
    m.metalness = texture(sampler2D(metalnessTransferFunction, samplerLinear), tc).r;
    return m;
}

// Returns the new direction; cosine of the scattering angle is sampled analytically.
vec3 samplePhaseHG(vec3 dir, float g, vec2 random) {
    float cosT;
    if (abs(g) < 1e-3) {
        cosT = 1.0 - 2.0 * random.x;
    } else {
        float s = (1.0 - g * g) / (1.0 - g + 2.0 * g * random.x);
        cosT = (1.0 + g * g - s * s) / (2.0 * g);
    }
    float sinT = sqrt(clamp(1.0 - cosT * cosT, 0.0, 1.0));
    float phi = TwoPI * random.y;
    return getNormalMat(dir) * vec3(sinT * cos(phi), sinT * sin(phi), cosT);
}

// Mixture sampling: 2/3 cosine-weighted diffuse, 1/3 bounded-VNDF GGX.
// weight = pbr() (BRDF * cos) / mixture pdf. All BRDF maths comes from pbr.inc.glsl.
vec3 scatterSurface(vec3 viewOS, vec3 nOS, Material m, vec3 f0Mat, out vec3 weight, out uint type) {
    mat3 tbn = getNormalMat(nOS);
    vec3 viewTS = transpose(tbn) * viewOS;

    vec3 lTS;
    if (rand() < 2.0 / 3.0) { lTS = sampleDirCosine(rand2());                          type = RAY_DIFFUSE;  }
    else                    { lTS = sampleGGXReflection(viewTS, m.roughness, rand2()); type = RAY_SPECULAR; }

    if (lTS.z <= 0.0 || viewTS.z <= 0.0) { weight = vec3(0.0); return tbn * lTS; }

    float pdf = (2.0 / 3.0) * lTS.z / PI
              + (1.0 / 3.0) * ggxReflectionPDF(viewTS, lTS, m.roughness);
    weight = pbr(lTS, viewTS, vec3(0.0, 0.0, 1.0), f0Mat, m.color, vec3(1.0),
                 m.roughness, m.metalness, false) / max(pdf, 1e-6);
    return tbn * lTS;
}

// type: RAY_PRIMARY = from camera, RAY_DIFFUSE = diffuse bounce, RAY_SPECULAR = specular bounce
vec3 sampleEnvironment(vec3 dirWS, uint type) {
    if (type == RAY_DIFFUSE)
        return textureLod(samplerCube(envMapDiffuse, samplerLinear), dirWS, 0.0).rgb;

    vec3 sky = textureLod(samplerCube(envMapSpecular, samplerLinear), dirWS, 0.0).rgb;
    if (type == RAY_PRIMARY) {
        // Clamp to prevent fireflies when a ray randomly passes through the volume
        sky = clamp(sky, vec3(0.0), vec3(2.0));
    }
    return sky;
}

struct Ray { vec3 originOS; vec3 dirOS; vec3 dirWS; uint type; };

Ray makeRay(vec2 uv, vec2 pixelOffset, vec2 jitter) {
    vec2 ndc = (uv + pixelOffset) * 2.0 - 1.0;
    float vx = ndc.x / camera.proj[0][0];
    float vy = -ndc.y / camera.proj[1][1];   // same convention as volume_geometry.frag.glsl
    vec3 dirWS = normalize((camera.invView * vec4(vx, vy, 1.0, 0.0)).xyz);
    vec3 originWS = camera.invView[3].xyz;

    // depth-of-field style divergence
    mat3 tbn = getNormalMat(dirWS);
    dirWS = normalize(dirWS + tbn * vec3(jitter, 0.0));

    Ray r;
    r.originOS = (invModel * vec4(originWS, 1.0)).xyz;
    r.dirOS = normalize((invModel * vec4(dirWS, 0.0)).xyz);
    r.dirWS = dirWS;
    r.type = RAY_PRIMARY;
    return r;
}

bool rayBounds(Ray r, out vec3 entry) {
    vec3 inv = 1.0 / r.dirOS;
    vec3 t1 = (vec3(0.0) - r.originOS) * inv;
    vec3 t2 = (vec3(1.0) - r.originOS) * inv;
    vec3 tmin = min(t1, t2), tmax = max(t1, t2);
    float tEnter = max(max(tmin.x, tmin.y), tmin.z);
    float tExit  = min(min(tmax.x, tmax.y), tmax.z);
    if (tExit < 0.0 || tEnter > tExit) { entry = vec3(0.0); return false; }
    entry = r.originOS + r.dirOS * max(tEnter, 0.0);
    return true;
}

const uint MaxSteps = 300u;
HitInfo DeltaTrackOctree(vec3 position, Ray ray, inout uint rngState) {
    HitInfo hitInfo = HitInfo(false, vec3(0.0), vec3(0.0), vec3(0.0), Material(vec3(0.0), 0.0, 0.0), false);

    vec3 uv = GetVolumeCoords(position);

    // Initialize octree variables
    int octreeLevel = 0;
    ivec3 octreeId = GetOctreeId(octreeLevel, uv);

    float t = 0.0;
    vec3 dirWS = mat3(model) * ray.dirOS;
    float factor = 1.0 / length(dirWS);

    for (int i = 0; i < MaxSteps; i++) {
        vec3 prevSamplePos = position + ray.dirOS * t;
        vec3 prevUV = GetVolumeCoords(prevSamplePos);

        float octreeValue = GetOctreeValueById(octreeLevel, octreeId);
        float sigmaTCell = DensityToSigma(octreeValue);

        float meanFreePath = 1.0 / sigmaTCell;
        float cellSize = GetCellSize(octreeLevel);

        if (octreeLevel < 7 && meanFreePath < cellSize * increaseThreshold) {
            octreeId = GetChildOctreeId(octreeLevel, octreeId, prevUV);
            octreeLevel++;
        } else if (octreeLevel > 0) {
            // If octree level > 0 and level not increased
            float parentCellSize = GetCellSize(octreeLevel - 1);
            ivec3 parentId = octreeId / 2;

            float parentValue = GetOctreeValueById(octreeLevel - 1, parentId);
            float parentCellSigmaT = DensityToSigma(parentValue);
            parentCellSigmaT = max(parentCellSigmaT, 0.001);

            float parentMeanFreePath = 1.0 / parentCellSigmaT;
            if (parentMeanFreePath > parentCellSize * increaseThreshold) {
                octreeId = parentId;
                octreeLevel--;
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
            vec4 skyData = sampleEnvironment(dirWS, ray.type);
            return throughput * skyData.rgb;
        }

        // Calculate surface/volume scattering probability
        vec3 uv = GetVolumeCoords(hit.hitPointOS);
        float density = SampleDensity(uv);
        float sigma = DensityToSigma(density);
        float a = sigma / _SigmaS;

        float pBRDF = a * (1 - exp(-sd * length(hit.gradient)));
        vec2 random;
        random.x = RandomValue(rngState);
        random.y = RandomValue(rngState);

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

const uint NumSamples = 8u;
void main() {
    uvec2 outputTexSize = uvec2(imageSize(outImage));
    uvec2 texCoord = gl_GlobalInvocationID.xy;

    if (any(greaterThanEqual(texCoord, outputTexSize)))
        return;

    vec2 uv = (vec2(texCoord) + 0.5) / vec2(outputTexSize);

    vec2 pixelOffset = vec2(Halton(2, _FrameID) - 0.5, Halton(3, _FrameID) - 0.5) / vec2(numPixels);

    // Create seed for random number generator
    uvec2 pixelCoord = uvec2(uv * vec2(texCoord));
    uint pixelIndex = pixelCoord.y * numPixels.x + pixelCoord.x;
    uint rngState = pixelIndex + uint(_FrameID) * 719393u;

    vec2 jitter = RandomPointInCircle(rngState) * divergeStrength;
    Ray ray = GetRay(uv, invModel, pixelOffset, jitter);

    vec4 result;
    vec3 hitPoint;
    if (RayBoundingBoxOS(ray, hitPoint)) {
        vec3 color = Trace(hitPoint, ray, rngState);
        result = vec4(color, 1);
    }
    else {
        result = SampleEnvironment(ray.dirWS, 0);
    }
    imageStore(outImage, ivec2(texCoord), result);
}
