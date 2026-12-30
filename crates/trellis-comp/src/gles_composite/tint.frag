// The finished frame, each channel multiplied by the night light's factor.
#if defined(EXTERNAL)
uniform samplerExternalOES tex;
#else
uniform sampler2D tex;
#endif
uniform float alpha;
#if defined(DEBUG_FLAGS)
uniform float tint;
#endif
uniform vec3 u_factors;
varying vec2 v_coords;

void main() {
    vec4 color = texture2D(tex, v_coords);
    gl_FragColor = vec4(color.rgb * u_factors, 1.0) * alpha;
}
