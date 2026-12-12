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

uint rngState;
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

struct Hit {
    bool didHit;
    vec3 posOS;
    vec3 normalOS;
    vec3 gradient;
    float density;
    Material material;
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
vec3 samplePhaseHG(vec3 dir, float g, vec2 r) {
    float cosT;
    if (abs(g) < 1e-3) cosT = 1.0 - 2.0 * r.x;
    else {
        float s = (1.0 - g * g) / (1.0 - g + 2.0 * g * r.x);
        cosT = (1.0 + g * g - s * s) / (2.0 * g);
    }
    float sinT = sqrt(clamp(1.0 - cosT * cosT, 0.0, 1.0));
    float phi = TwoPI * r.y;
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

Hit deltaTrackOctree(vec3 position, Ray ray) {
    Hit hit;
    hit.didHit = false;

    vec3 uv = position;
    int level = 0;
    ivec3 id = octreeId(level, clamp(uv, vec3(0.0), vec3(0.999999)));

    float t = 0.0;
    vec3 dirWS = mat3(model) * ray.dirOS;
    float factor = 1.0 / length(dirWS);

    for (int i = 0; i < MAX_STEPS; i++) {
        vec3 prevPos = position + ray.dirOS * t;

        float sigmaTCell = max(densityToSigma(octreeValue(level, id)), 1e-4);
        float meanFreePath = 1.0 / sigmaTCell;

        if (level < OCTREE_LEVELS - 1 && meanFreePath < cellSize(level) * increaseThreshold) {
            id = childId(level, id, clamp(prevPos, vec3(0.0), vec3(0.999999)));
            level++;
        } else if (level > 0) {
            ivec3 parent = id / 2;
            float parentSigma = max(densityToSigma(octreeValue(level - 1, parent)), 0.001);
            if (1.0 / parentSigma > cellSize(level - 1) * increaseThreshold) {
                id = parent;
                level--;
                sigmaTCell = parentSigma;
            }
        }

        float dist = -log(1.0 - rand()) / sigmaTCell;
        float step = dist * factor;

        ivec3 nextId;
        float maxStep = rayCellExit(level, id, prevPos, ray.dirOS, nextId);

        if (maxStep <= step) {
            id = nextId;
            t += maxStep + 1e-6;
            if (invalidCell(level, id)) return hit;
        } else {
            t += step;
            vec3 samplePos = position + ray.dirOS * t;
            if (!inVolume(samplePos)) return hit;

            float density = sampleDensity(samplePos);
            float sigma = densityToSigma(density);

            if (sigma / sigmaTCell > rand()) {
                vec3 g = calculateGradient(samplePos);
                hit.didHit = true;
                hit.posOS = samplePos;
                hit.gradient = g;
                hit.normalOS = normalize(g + 1e-6);
                hit.density = density;
                hit.material = sampleMaterial(density);
                return hit;
            }
        }
    }
    return hit;
}

const uint MaxBounces = 5u;
vec3 trace(vec3 position, Ray ray) {
    vec3 throughput = vec3(1.0);

    for (uint i = 0u; i < MaxBounces; i++) {
        Hit hit = deltaTrackOctree(position, ray);

        if (!hit.didHit) {
            vec3 dirWS = normalize(mat3(model) * ray.dirOS);
            return throughput * sampleEnvironment(dirWS, ray.type);
        }

        float a = densityToSigma(hit.density);
        float pBRDF = a * (1.0 - exp(-sd * length(hit.gradient)));

        vec3 f0Mat = mix(f0, hit.material.color, hit.material.metalness);

        if (pBRDF > rand()) {
            // Surface scattering
            vec3 viewOS = normalize(-ray.dirOS);
            if (dot(ray.dirOS, hit.normalOS) > 0.0) {   // back-facing: pass through
                position = hit.posOS;
                continue;
            }
            vec3 nextFactor;
            vec3 nextDir = scatterSurface(viewOS, hit.normalOS, hit.material, f0Mat, nextFactor, ray.type);
            ray.dirOS = normalize(nextDir);
            throughput *= nextFactor;
        } else {
            // Volumetric scattering
            ray.dirOS = normalize(samplePhaseHG(ray.dirOS, gPhase, rand2()));
            ray.type = RAY_DIFFUSE;
            throughput *= sqrt(hit.material.color);   // reduce colour loss
        }
        position = hit.posOS;
        ray.originOS = hit.posOS;

        // Russian roulette
        if (i > 3u) {
            float pExtinct = clamp(1.0 - max(max(throughput.r, throughput.g), throughput.b), 0.0, 1.0);
            // alternative: pExtinct = clamp(1.0 - luminance(throughput), 0.0, 1.0);
            if (rand() < pExtinct) return vec3(0.0);
            throughput /= (1.0 - pExtinct);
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

    vec3 color = vec3(0.0);
    for (uint i = 0u; i < NumSamples; i++) {

        vec2 halton = vec2(
                float(bitfieldReverse(i)) * 2.3283064365386963e-10,
                fract(float(i) * 0.6180339887)) - 0.5;   // low-discrepancy sub-pixel jitter
        vec2 pixelOffset = halton / vec2(outputTexSize);

        rngState = texCoord.y * outputTexSize.x + texCoord.x + i * 719393u;

        Ray ray = makeRay(uv, pixelOffset, randomInCircle() * divergeStrength);

        vec3 entry;
        if (rayBounds(ray, entry))
            color += trace(entry, ray);
        else
            color += sampleEnvironment(ray.dirWS, RAY_PRIMARY);
    }

    color /= float(NumSamples);
    imageStore(outImage, ivec2(texCoord), vec4(color, 1.0));
}
