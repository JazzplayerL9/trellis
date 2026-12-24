// A soft shadow of u_cast, cut out where u_shape (what casts it) is.
uniform vec2 size;
uniform float alpha;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
uniform vec2 u_origin;
uniform vec4 u_shape;
uniform vec4 u_cast;
uniform float u_radius;
uniform float u_reach;
uniform vec4 u_color;
varying vec2 v_coords;

void main() {
    vec2 p = u_origin + v_coords * size;
    float t = 1.0 - clamp(rounded_distance(p, u_cast, u_radius) / max(u_reach, 1.0), 0.0, 1.0);
    float strength = t * t * t * (1.0 - coverage(p, u_shape, u_radius));
    gl_FragColor = vec4(u_color.rgb, 1.0) * u_color.a * strength * alpha;
}
