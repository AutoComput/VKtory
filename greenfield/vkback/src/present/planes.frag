#version 450
// A presented plane over the planes below it (present/planes.rs): its source rectangle (`uv`, texture
// coordinates) stretched over its place, sampled bilinearly inside `lim` (the rectangle's outer texel
// centres, so the filter never reads past a crop), blended premultiplied (ONE, ONE_MINUS_SRC_ALPHA):
// out = top.rgb + bottom.rgb * (1 - top.a). The swapchain holds display-encoded values, as plane 0 is
// written: an _SRGB plane (decoded by the sampler) is encoded again (flags bit 0); an _SRGB swapchain
// (which encodes on write) gets the values decoded (bit 1). NaN counts as 0.
layout(set = 0, binding = 0) uniform sampler2D tex;
layout(push_constant) uniform P { vec4 rect; vec4 uv; vec4 lim; uint flags; } p;
layout(location = 0) in vec2 t;
layout(location = 0) out vec4 o;
vec3 decode(vec3 c) {
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), greaterThan(c, vec3(0.04045)));
}
vec3 encode(vec3 c) {
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, greaterThan(c, vec3(0.0031308)));
}
void main() {
    vec2 s = clamp(mix(p.uv.xy, p.uv.zw, t), p.lim.xy, p.lim.zw);
    vec4 c = textureLod(tex, s, 0.0);
    c = clamp(mix(c, vec4(0.0), isnan(c)), 0.0, 1.0);
    if ((p.flags & 1u) != 0u) c.rgb = encode(c.rgb);
    if ((p.flags & 2u) != 0u) c.rgb = decode(c.rgb);
    o = c;
}
