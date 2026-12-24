// A client surface with its corners cut. u_src maps texture coordinates to 0..1 across u_dst.
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
uniform vec4 u_src;
uniform vec4 u_dst;
uniform vec4 u_clip;
uniform float u_radius;
varying vec2 v_coords;

void main() {
    vec4 color = texture2D(tex, v_coords);
#if defined(NO_ALPHA)
    color = vec4(color.rgb, 1.0);
#endif
    vec2 p = u_dst.xy + (v_coords - u_src.xy) / u_src.zw * u_dst.zw;
    gl_FragColor = color * alpha * coverage(p, u_clip, u_radius);
}
