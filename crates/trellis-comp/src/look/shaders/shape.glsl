// Same formulas as look/shape.rs; change both together (tests/look_gles.rs compares them).
#ifdef GL_FRAGMENT_PRECISION_HIGH
precision highp float;
#else
precision mediump float;
#endif

// Signed distance from p to the edge of rect (x, y, w, h) with corners of radius r.
float rounded_distance(vec2 p, vec4 rect, float r) {
    vec2 q = abs(p - rect.xy - rect.zw * 0.5) - rect.zw * 0.5 + r;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - r;
}

float coverage(vec2 p, vec4 rect, float r) {
    return clamp(0.5 - rounded_distance(p, rect, r), 0.0, 1.0);
}
