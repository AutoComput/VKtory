#version 450
// A presented plane's quad (present/planes.rs): a triangle strip over `rect` (NDC x0, y0, x1, y1), `t`
// running 0..1 across it.
layout(push_constant) uniform P { vec4 rect; vec4 uv; vec4 lim; uint flags; } p;
layout(location = 0) out vec2 t;
void main() {
    vec2 c = vec2(gl_VertexIndex & 1, gl_VertexIndex >> 1);
    t = c;
    gl_Position = vec4(mix(p.rect.xy, p.rect.zw, c), 0.0, 1.0);
}
