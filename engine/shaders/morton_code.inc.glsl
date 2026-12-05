uint voxelIndex(uvec3 vector, uvec3 size) {
    vector = min(size, vector);

    return vector.z * size.x * size.y +
    vector.y * size.x +
    vector.x;
}

uvec3 vectorFromVoxelIndex(uint voxelIndex, uvec3 size) {
    return uvec3(voxelIndex % size.x,
            (voxelIndex / size.x) % size.y,
            voxelIndex / (size.x * size.y));
}
