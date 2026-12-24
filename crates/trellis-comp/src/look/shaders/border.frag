// The ring along the inside edge of u_rect, colored along its diagonal.
uniform vec2 size;
uniform float alpha;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
uniform vec4 u_rect;
uniform float u_radius;
uniform float u_thickness;
uniform vec4 u_start;
uniform vec4 u_end;
varying vec2 v_coords;

void main() {
    vec2 p = u_rect.xy + v_coords * size;
    vec4 inner = vec4(u_rect.xy + u_thickness, u_rect.zw - 2.0 * u_thickness);
    float ring = coverage(p, u_rect, u_radius)
        * (1.0 - coverage(p, inner, max(u_radius - u_thickness, 0.0)));
    vec2 along = (p - u_rect.xy) / u_rect.zw;
    vec4 color = mix(u_start, u_end, clamp((along.x + along.y) * 0.5, 0.0, 1.0));
    gl_FragColor = vec4(color.rgb, 1.0) * color.a * ring * alpha;
}
