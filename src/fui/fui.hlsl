// The layer's own interface (`crate::fui`): quads from a list, each a slanted box filled with a colour that
// runs from its top to its bottom, or a glyph from the atlas (Fira Sans Condensed, SIL Open Font License),
// drawn with premultiplied alpha. Edges are smoothed over a pixel, the slanted ones too.
//
// An item is 20 floats: rect (x, y, w, h, target pixels), the atlas cell (x, y, w, h; w 0 for a box),
// the top colour and the bottom colour (straight, 0-1, alpha last), slant (pixels the top stands right
// of the bottom), then two unused.

ByteAddressBuffer items : register(t0);
ByteAddressBuffer atlas : register(t1);

cbuffer Fui : register(b0)
{
    float2 target;  // the target's size in pixels
    float hdr;      // 1: the target holds ST 2084 codes
    float white;    // nits of the interface's white (HDR)
    uint atlasW;
    uint atlasH;
    float2 pad;
};

struct V
{
    float4 position : SV_Position;
    nointerpolation uint item : ITEM;
};

float4 load4(uint item, uint k)
{
    return asfloat(items.Load4(item * 80 + k * 16));
}

V vs(uint vid : SV_VertexID, uint iid : SV_InstanceID)
{
    float4 rect = load4(iid, 0);
    float4 extra = load4(iid, 4);
    float slant = extra.x;
    // Two triangles over the box widened by a pixel each way and by the slant.
    uint corner = (0xda4u >> (vid * 2)) & 3u; // corners 0, 1, 2, 2, 1, 3 (bit 0 right, bit 1 down)
    float2 c = float2(corner & 1, corner >> 1);
    float x0 = rect.x - 1.0 + min(slant, 0.0);
    float x1 = rect.x + rect.z + 1.0 + max(slant, 0.0);
    float2 p = float2(lerp(x0, x1, c.x), lerp(rect.y - 1.0, rect.y + rect.w + 1.0, c.y));
    V o;
    o.position = float4(p / target * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
    o.item = iid;
    return o;
}

float texel(int2 p)
{
    if (p.x < 0 || p.y < 0 || p.x >= (int)atlasW || p.y >= (int)atlasH)
        return 0.0;
    uint o = (uint)p.y * atlasW + (uint)p.x;
    uint w = atlas.Load(o & ~3u);
    return float((w >> ((o & 3u) * 8u)) & 0xffu) / 255.0;
}

float bilinear(float2 px)
{
    px -= 0.5;
    int2 i = (int2)floor(px);
    float2 f = px - (float2)i;
    float a = texel(i), b = texel(i + int2(1, 0)), c = texel(i + int2(0, 1)), d = texel(i + int2(1, 1));
    return lerp(lerp(a, b, f.x), lerp(c, d, f.x), f.y);
}

float pq(float nits)
{
    const float m1 = 0.1593017578125, m2 = 78.84375, c1 = 0.8359375, c2 = 18.8515625, c3 = 18.6875;
    float y = pow(saturate(nits / 10000.0), m1);
    return pow((c1 + c2 * y) / (1.0 + c3 * y), m2);
}

float4 ps(V v) : SV_Target
{
    float4 rect = load4(v.item, 0);
    float4 cell = load4(v.item, 1);
    float4 top = load4(v.item, 2);
    float4 bottom = load4(v.item, 3);
    float slant = load4(v.item, 4).x;
    float2 p = v.position.xy;
    float t = saturate((p.y - rect.y) / max(rect.w, 1e-3));
    // The slant moves the box right toward its top.
    float shift = slant * (1.0 - t);
    float lx = p.x - rect.x - shift;
    float cover;
    if (cell.z <= 0.0)
    {
        // The slanted edges' distance across, in pixels: horizontal distance times cos of the slant.
        float k = rsqrt(1.0 + (slant / max(rect.w, 1e-3)) * (slant / max(rect.w, 1e-3)));
        float h = saturate((lx * k) + 0.5) * saturate(((rect.z - lx) * k) + 0.5);
        float vtc = saturate(p.y - rect.y + 0.5) * saturate(rect.y + rect.w - p.y + 0.5);
        cover = h * vtc;
    }
    else
    {
        float2 local = float2(lx, p.y - rect.y) / rect.zw;
        if (any(local < -0.05) || any(local > 1.05))
            return 0.0;
        float2 per = cell.zw / rect.zw; // atlas pixels a target pixel
        float2 px = cell.xy + local * cell.zw;
        // A grid of taps over the pixel's footprint in the atlas: more where the glyph is shrunk more.
        uint n = (uint)clamp(ceil(max(per.x, per.y) / 1.5), 2.0, 6.0);
        cover = 0.0;
        for (uint j = 0; j < n; j++)
            for (uint i = 0; i < n; i++)
                cover += bilinear(px + per * (float2(i + 0.5, j + 0.5) / n - 0.5));
        cover /= (float)(n * n);
        // Sharpen a little at small sizes.
        cover = saturate((cover - 0.5) * lerp(1.0, 1.3, saturate(per.y / 3.0)) + 0.5);
    }
    float4 c = lerp(top, bottom, t);
    float a = c.a * cover;
    if (hdr > 0.5)
    {
        float3 lit = pow(saturate(c.rgb), 2.2) * white;
        return float4(float3(pq(lit.r), pq(lit.g), pq(lit.b)) * a, a);
    }
    return float4(c.rgb * a, a);
}
