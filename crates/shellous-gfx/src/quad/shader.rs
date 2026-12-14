//! The quad shaders: one program for every kind of quad.

pub(super) const VERTEX: &str = r"#version 300 es
layout(location = 0) in vec4 a_rect;
layout(location = 1) in vec4 a_color;
layout(location = 2) in vec4 a_border_color; // image: uv
layout(location = 3) in float a_border_width;
layout(location = 4) in vec4 a_data; // rect, image: corner radii; glyph: uv; fillet: corner
layout(location = 5) in uint a_kind; // low 8 bits; images keep their id above
layout(location = 6) in vec4 a_clip; // x0, y0, x1, y1; all zero: none

uniform vec2 u_viewport;

out vec2 v_local;
out vec2 v_half;
out vec4 v_color;
out vec4 v_border_color;
out float v_border_width;
out vec4 v_data;
out vec2 v_uv;
flat out uint v_kind;
// Buffer-pixel position, and the clip rect it must lie in.
out vec2 v_pos;
flat out vec4 v_clip;

const uint KIND_RECT = 0u;
const uint KIND_GLYPH = 1u;
const uint KIND_FILLET = 2u;
const uint KIND_IMAGE = 3u;

void main() {
    uint kind = a_kind & 0xffu;
    // Triangle strip corners: (0,0) (1,0) (0,1) (1,1).
    vec2 corner = vec2(float(gl_VertexID & 1), float(gl_VertexID >> 1));
    bool glyph = kind == KIND_GLYPH;
    // Rects and images grow by 1px so the anti-aliased edge is not clipped;
    // glyphs map their bitmap 1:1, and fillets keep hard straight edges.
    float grow = kind == KIND_RECT || kind == KIND_IMAGE ? 1.0 : 0.0;
    vec2 pos = a_rect.xy - grow + corner * (a_rect.zw + 2.0 * grow);

    v_half = a_rect.zw * 0.5;
    v_local = pos - (a_rect.xy + v_half);
    v_color = a_color;
    v_border_color = a_border_color;
    v_border_width = a_border_width;
    // Glyphs: this corner's atlas coordinate. Rects, fillets: as given, the
    // same at every vertex.
    v_data = glyph ? vec4(mix(a_data.xy, a_data.zw, corner), 0.0, 0.0) : a_data;
    // Images: the uv of this (grown) corner, a hair outside the region; the
    // texture clamps to its edge.
    v_uv = mix(a_border_color.xy, a_border_color.zw, (pos - a_rect.xy) / max(a_rect.zw, vec2(1.0)));
    v_kind = kind;
    v_pos = pos;
    v_clip = a_clip;

    vec2 ndc = pos / u_viewport * 2.0 - 1.0;
    gl_Position = vec4(ndc.x, -ndc.y, 0.0, 1.0);
}
";

pub(super) const FRAGMENT: &str = r"#version 300 es
// Full precision: positions, clip edges and texel addresses on a 4K
// surface are past what mediump (possibly fp16) represents exactly.
precision highp float;

uniform sampler2D u_atlas;
uniform sampler2D u_image;

in vec2 v_local;
in vec2 v_half;
in vec4 v_color;
in vec4 v_border_color;
in float v_border_width;
in vec4 v_data;
in vec2 v_uv;
flat in uint v_kind;
in vec2 v_pos;
flat in vec4 v_clip;

out vec4 frag;

const uint KIND_RECT = 0u;
const uint KIND_GLYPH = 1u;
const uint KIND_FILLET = 2u;
const uint KIND_IMAGE = 3u;

// Signed distance to a box with one radius per corner; `r` is top-left,
// top-right, bottom-right, bottom-left, and y grows downward.
float sd_round_box(vec2 p, vec2 half_size, vec4 r) {
    vec2 side = p.x > 0.0 ? r.yz : r.xw; // (top, bottom) on this side
    float radius = p.y > 0.0 ? side.y : side.x;
    radius = min(radius, min(half_size.x, half_size.y));
    vec2 q = abs(p) - half_size + radius;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - radius;
}

// The quad's premultiplied color at this pixel, before clipping.
vec4 shade() {
    if (v_kind == KIND_GLYPH) {
        return v_color * texture(u_atlas, v_data.xy).r; // premultiplied
    }
    if (v_kind == KIND_FILLET) {
        // Outward direction of the filled corner; the hollow circle is
        // centred on the opposite corner, radius the shorter side.
        uint c = uint(v_data.x + 0.5);
        vec2 dir = vec2(c == 1u || c == 2u ? 1.0 : -1.0, c >= 2u ? 1.0 : -1.0);
        float r = 2.0 * min(v_half.x, v_half.y);
        float d = r - length(v_local + dir * v_half);
        return v_color * clamp(0.5 - d, 0.0, 1.0);
    }

    float d = sd_round_box(v_local, v_half, v_data);
    // 1px wide edge ramp centered on the boundary.
    float coverage = clamp(0.5 - d, 0.0, 1.0);

    if (v_kind == KIND_IMAGE) {
        // Premultiplied texels, faded by the opacity in `v_color`.
        return texture(u_image, v_uv) * v_color * coverage;
    }

    vec4 color = v_color;
    if (v_border_width > 0.0) {
        float inner = clamp(0.5 - (d + v_border_width), 0.0, 1.0);
        color = mix(v_border_color, v_color, inner);
    }
    return color * coverage; // premultiplied
}

void main() {
    // A clipping ancestor hides what lies outside it. Its edges are on
    // whole pixels, so a hard test at the pixel centre is exact.
    bool clipped = v_clip.z > v_clip.x
        && (any(lessThan(v_pos, v_clip.xy)) || any(greaterThanEqual(v_pos, v_clip.zw)));
    frag = clipped ? vec4(0.0) : shade();
}
";
