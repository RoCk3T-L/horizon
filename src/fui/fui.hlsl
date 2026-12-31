// The layer's own interface (`crate::fui`): quads from a list, each a slanted box filled with a colour that
// runs from its top to its bottom, a glyph from the atlas (Fira Sans Condensed, SIL Open Font License),
// or one of the HUD materials (analogue gauge/needle, digital RPM rail, and an anti-aliased ring).
// Drawn with premultiplied alpha. Edges are smoothed over a pixel, the slanted ones too.
//
// An item is 24 floats (96 bytes): rect (x, y, w, h, target pixels), the atlas cell / material tag
// (x, y, z: 0 box, >0 glyph, -1 analogue gauge, -2 analogue needle, -3 digital rail, -4 ring, -6 line),
// the top colour and the bottom colour (straight, 0-1, alpha last), slant (pixels the top stands right
// of the bottom), one unused, then four material parameters (for the gauge materials the third is the
// item's own opacity, 0-1, so a whole layer can fade out).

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
    return asfloat(items.Load4(item * 96 + k * 16));
}

V vs(uint vid : SV_VertexID, uint iid : SV_InstanceID)
{
    float4 rect = load4(iid, 0);
    float4 extra = load4(iid, 4);
    float4 prm = load4(iid, 5);
    float slant = extra.x;
    // Two triangles over the box widened by a pixel each way and by the slant.
    uint corner = (0xda4u >> (vid * 2)) & 3u; // corners 0, 1, 2, 2, 1, 3 (bit 0 right, bit 1 down)
    float2 c = float2(corner & 1, corner >> 1);
    float x0 = rect.x - 1.0 + min(slant, 0.0);
    float x1 = rect.x + rect.z + 1.0 + max(slant, 0.0);
    float2 p = float2(lerp(x0, x1, c.x), lerp(rect.y - 1.0, rect.y + rect.w + 1.0, c.y));
    // Rotated text carries its angle in extra.y and its pivot in prm.xy.
    if (extra.y != 0.0)
    {
        float2 d = p - prm.xy;
        float ca = cos(extra.y), sa = sin(extra.y);
        p = prm.xy + float2(d.x * ca - d.y * sa, d.x * sa + d.y * ca);
    }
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

float nativeAtan2(float y, float x)
{
    float angle = atan(y / x);
    if (x < 0.0)
        angle += y >= 0.0 ? 3.1415927410125732 : -3.1415927410125732;
    else if (x == 0.0)
        angle = y < 0.0 ? -1.5707963705062866 : 1.5707963705062866;
    return angle;
}

// The analogue gauge material (FH6-inspired): segmented outer ring with notches and 1000 RPM
// dashes, magenta after the redline, and the soft dark radial shade inside the ring.
float4 analogGauge(float2 p, float4 rect, float4 prm)
{
    float2 uv = (p - rect.xy) / rect.zw;
    float2 q = (uv * 2.0) - 1.0;
    float radius = length(q);

    float ratioAngle = atan(q.x / -q.y);
    if (q.y > 0.0)
        ratioAngle += q.x >= 0.0 ? 3.1415927410125732 : -3.1415927410125732;
    float rawAngle = (ratioAngle + 2.6179938316345215) * 0.23873241245746613;
    if (q.y == 0.0)
        rawAngle = q.x >= 0.0 ? 1.0 : 0.2499999701976776;
    float angle = saturate(rawAngle);
    float radialWidth = length(float2(ddx(radius), ddy(radius)));
    float angularWidth = length(float2(ddx(rawAngle), ddy(rawAngle)));
    radialWidth = max(radialWidth, 1e-5);
    angularWidth = max(angularWidth, 1e-5);

    float dashInterval = max(prm.y, 1e-4);
    float dashOffset = rawAngle - (floor((rawAngle / dashInterval) + 0.5) * dashInterval);
    float dashLeading = saturate((dashOffset + 0.0022499999031424522) / angularWidth);
    float dashTrailing = saturate((0.0022499999031424522 - dashOffset) / angularWidth);
    float outerBandInner = saturate((radius - 0.9474999904632568) / radialWidth);
    float outerEdge = saturate((1.0 - radius) / radialWidth);
    float longDash = dashLeading * dashTrailing * outerBandInner;

    float notchOffset = angle - (floor((angle / dashInterval) + 0.5) * dashInterval);
    float notchLeading = saturate((notchOffset + 0.0022499999031424522) / angularWidth);
    float notchTrailing = saturate((0.013750000856816769 - notchOffset) / angularWidth);
    float notch = notchLeading * notchTrailing;
    float ringInner = saturate((radius - 0.9674999713897705) / radialWidth);
    float ringAndDashes = (((1.0 - notch) * ringInner) + longDash) * outerEdge;

    float shadeInner = saturate((radius - 0.75) / radialWidth);
    float sweepLeading = saturate((rawAngle + 0.0022499999031424522) / angularWidth);
    float sweepTrailing = saturate((1.0022499561309814 - rawAngle) / angularWidth);
    float sweepMask = sweepLeading * sweepTrailing;
    float shadeLeading = saturate((rawAngle + 0.0033749998547136784) / angularWidth);
    float shadeTrailing = saturate((1.0011249780654907 - rawAngle) / angularWidth);
    float beforeRedline = saturate((prm.x - rawAngle) / angularWidth);

    float redlineBlue = (beforeRedline * 0.46666663885116577) + 0.5333333611488342;
    float coloredRing = (ringAndDashes * (1.0 - (0.699999988079071 * beforeRedline))) * sweepMask;
    float radialShade = outerEdge * (0.20000000298023224 - ((1.0 - radius) * 0.800000011920929));
    radialShade *= shadeInner * shadeLeading * shadeTrailing;
    float combinedAlpha = coloredRing + radialShade - (coloredRing * radialShade);

    float red = coloredRing * sweepMask;
    float green = coloredRing * sweepMask * beforeRedline;
    float blue = coloredRing * sweepMask * redlineBlue;
    float denominator = combinedAlpha + 0.000009999999747378752;
    float3 straightColor = float3(red, green, blue) / denominator;
    return float4(straightColor * combinedAlpha, combinedAlpha);
}

// The analogue needle material (FH6-inspired): a short tapered white needle from 0.54 to 0.98
// of the dial radius with its soft dark motion shadow.
float4 analogNeedle(float2 p, float4 rect, float4 prm)
{
    float2 uv = (p - rect.xy) / rect.zw;
    float2 q = (uv * 2.0 - 1.0) * 144.0;
    float ca = cos(prm.x), sa = sin(prm.x);
    float rx = q.x * ca + q.y * sa;
    float ry = -q.x * sa + q.y * ca;
    float2 nuv = float2((rx - 34.5) / 110.0, (ry + 90.0) / 180.0);
    float inBox = step(0.0, nuv.x) * step(nuv.x, 1.0) * step(0.0, nuv.y) * step(nuv.y, 1.0);
    float x = nuv.x + 0.2800000011920929;
    float y = (nuv.y - 0.5) * (180.0 / 110.0);
    float yWidth = max(length(float2(ddx(y), ddy(y))), 1e-5);
    float angle = nativeAtan2(y, x);
    float radius = length(float2(x, y));
    float radialWidth = max(length(float2(ddx(radius), ddy(radius))), 1e-5);
    float blur = prm.y;

    float lowerEdge = sin(angle - min(0.0, blur)) * radius;
    float upperEdge = sin(angle - max(0.0, blur)) * radius;
    float blurExpansion = pow(saturate(abs(y) / (lowerEdge + 0.019999999552965164 - upperEdge)), 2.5);
    blurExpansion *= 0.02000001072883606;

    float radialDistance = radius - (0.7070000171661377 - blurExpansion);
    float halfWidth = 0.029999999329447746 - (radialDistance * 0.017452005296945572);
    float lineCoverage;
    float shadowCoverage;
    if (abs(blur) >= 0.0010000000474974513)
    {
        float leadingOuter = (halfWidth + lowerEdge) / yWidth;
        float leadingInner = (halfWidth + upperEdge) / yWidth;
        float trailingOuter = (halfWidth - lowerEdge) / yWidth;
        float trailingInner = (halfWidth - upperEdge) / yWidth;
        float edgeSpan = lowerEdge - upperEdge;
        float clippedCenter = max(
            saturate(-(leadingInner * yWidth) / edgeSpan),
            saturate((trailingOuter * yWidth) / -edgeSpan));
        lineCoverage = (1.0 - clippedCenter) * saturate(leadingOuter) * saturate(trailingInner);
        float softLeadingOuter = (leadingOuter * 0.20000000298023224) + 0.6000000238418579;
        float softLeadingInner = (leadingInner * 0.20000000298023224) + 0.6000000238418579;
        float softTrailingOuter = (trailingOuter * 0.20000000298023224) + 0.6000000238418579;
        float softTrailingInner = (trailingInner * 0.20000000298023224) + 0.6000000238418579;
        float clippedShadowCenter = max(
            saturate(-softLeadingInner / (softLeadingOuter - softLeadingInner)),
            saturate(softTrailingOuter / (softTrailingOuter - softTrailingInner)));
        shadowCoverage = (1.0 - clippedShadowCenter) * saturate(softLeadingOuter) * saturate(softTrailingInner);
    }
    else
    {
        float leading = (halfWidth + y) / yWidth;
        float trailing = (halfWidth - y) / yWidth;
        lineCoverage = saturate(leading) * saturate(trailing);
        shadowCoverage =
            saturate((leading * 0.20000000298023224) + 0.6000000238418579) *
            saturate((trailing * 0.20000000298023224) + 0.6000000238418579);
    }

    float radialStart = saturate(radialDistance / radialWidth);
    float radialEnd = saturate((0.5730000138282776 - radialDistance) / radialWidth);
    float endMask = max(
        saturate((radialDistance - 0.27300000190734863) / radialWidth),
        saturate((radius - 0.7070000171661377) * 3.66300368309021));
    float commonMask = radialStart * radialEnd * endMask;
    float lineAlpha = commonMask * lineCoverage * inBox;
    float shadowAlpha = commonMask * 0.05000000074505806 * shadowCoverage * inBox;
    float alpha = max(lineAlpha, shadowAlpha);
    return float4(lineAlpha, lineAlpha, lineAlpha, alpha);
}

// The digital RPM rail material (FH6-inspired): the slanted RPM rail with its dim track,
// magenta redline zone, white current marker, halo and redline glow.
float4 digitalGauge(float2 p, float4 rect, float4 prm)
{
    float2 uv = (p - rect.xy) / rect.zw;
    float horizontal = (uv.x * 302.0) - 17.0 + (uv.y * 4.8000001907348633);
    float vertical = uv.y * 24.0;
    float current = prm.x * 283.0;
    float redline = prm.y * 283.0;

    float verticalOffset = vertical - 12.5;
    float redlineHalf = redline * 0.5;
    float trackHalf = 140.5 - redlineHalf;

    float2 trackDistance = max(
        float2(
            abs(horizontal - 2.0 - redline - trackHalf) - trackHalf,
            abs(verticalOffset) - 6.5),
        0.0);
    float trackEdge = saturate(length(trackDistance) - 0.5);
    float currentSide = 0.5 + (saturate(current - horizontal) * 0.5);
    float currentTrack = currentSide * (1.0 - trackEdge);

    float2 inactiveDistance = max(
        float2(
            (1.0 - redlineHalf) + abs(horizontal - redlineHalf + 1.0),
            abs(verticalOffset) - 6.5),
        0.0);
    float inactiveEdge = saturate(length(inactiveDistance) - 0.5);
    float currentRatio = saturate(horizontal / max(min(current, redline), 1e-3));
    float inactiveLevel = 0.25 + (currentRatio * 0.25);
    inactiveLevel += (-0.099999994039535522 - (currentRatio * 0.25)) * saturate(horizontal - current);
    float inactiveTrack = inactiveLevel * (1.0 - inactiveEdge);

    float redlineSide = saturate(horizontal - redline);
    float redlineGreen = redlineSide * -0.46666663885116577;
    float combinedTrack = inactiveTrack + ((currentTrack - inactiveTrack) * redlineSide);

    float2 markerDistance = max(
        float2(
            abs(horizontal - current) - 0.5,
            abs(verticalOffset) - 7.0),
        0.0);
    float marker = 1.0 - saturate(length(markerDistance));

    float redFactor = (1.0 - redlineSide) + (marker * redlineSide);
    float greenFactor = (1.0 + redlineGreen) - (marker * redlineGreen);
    float alpha = combinedTrack + ((1.0 - combinedTrack) * marker);
    float greenChannel = alpha * redFactor;
    float blueBase = alpha * greenFactor;

    float2 haloDistance = max(
        float2(
            abs(horizontal - current) - 2.0,
            abs(vertical - 13.0) - 5.0),
        0.0);
    float halo = 1.0 - saturate((length(haloDistance) + 11.0) * 0.058823529630899429);
    float alphaWithHalo = alpha + ((1.0 - alpha) * halo);
    float greenWithHalo = greenChannel + ((1.0 - greenChannel) * halo);
    float blueBaseWithHalo = blueBase + ((1.0 - blueBase) * halo);

    float differenceHalf = (prm.x - prm.y) * 141.5;
    float midpoint = (prm.x + prm.y) * 141.5;
    float2 redlineGlowDistance = max(
        float2(
            8.0 - differenceHalf + abs(horizontal - midpoint),
            abs(vertical + 20.0) - 7.0),
        0.0);
    float redlineGlow = 1.0 - saturate((length(redlineGlowDistance) - 1.0) * 0.10000000149011612);
    float blueWithHalo = blueBaseWithHalo +
        (((alphaWithHalo * 0.30000001192092896) + 0.69999998807907104) * redlineGlow);

    float denominator = alphaWithHalo + 0.000009999999747378752;
    float3 straightColor = float3(alphaWithHalo, greenWithHalo, blueWithHalo) / denominator;
    return float4(straightColor * alphaWithHalo, alphaWithHalo);
}

// An anti-aliased ring with an optional soft glow (the gear ring, normal and at the shift point).
float4 ringMaterial(float2 p, float4 rect, float4 top, float4 bottom, float4 prm)
{
    float2 uv = (p - rect.xy) / rect.zw;
    float2 q = (uv * 2.0) - 1.0;
    float r = length(q);
    float aa = max(length(float2(ddx(r), ddy(r))), 1e-5);
    float inner = prm.x, outer = prm.y, glow = prm.z, strength = prm.w;
    float ringA = smoothstep(inner - aa, inner + aa, r) * (1.0 - smoothstep(outer - aa, outer + aa, r));
    float mid = 0.5 * (inner + outer);
    float halfT = 0.5 * (outer - inner);
    float glowA = 0.0;
    if (glow > 0.0 && strength > 0.0)
    {
        float t = saturate(1.0 - abs(r - mid) / max(halfT + glow, 1e-4));
        glowA = t * t * strength;
    }
    float4 c = float4(top.rgb * top.a, top.a);
    float4 g = float4(bottom.rgb * bottom.a, bottom.a);
    float a = ringA * c.a + glowA * g.a * (1.0 - ringA * c.a);
    float3 rgb = c.rgb * ringA + g.rgb * glowA * (1.0 - ringA * c.a);
    return float4(rgb, a);
}

// A wedge (annular sector): fill when extra.x == 0 (top at the outer radius, bottom at the inner),
// or an outline of extra.x pixels when extra.x > 0.
float4 wedgeMaterial(float2 p, float4 rect, float4 top, float4 bottom, float4 extra, float4 prm)
{
    float2 uv = (p - rect.xy) / rect.zw;
    float2 q = (uv * 2.0) - 1.0;
    float r = length(q);
    float ang = nativeAtan2(q.y, q.x);
    float inner = prm.x, outer = prm.y, a0 = prm.z, a1 = prm.w;
    float aaR = max(length(float2(ddx(r), ddy(r))), 1e-5);
    float aaA = max(length(float2(ddx(ang), ddy(ang))), 1e-5);
    float radialMask = smoothstep(inner - aaR, inner + aaR, r) * (1.0 - smoothstep(outer - aaR, outer + aaR, r));
    float angularMask = smoothstep(a0 - aaA, a0 + aaA, ang) * (1.0 - smoothstep(a1 - aaA, a1 + aaA, ang));
    float mask = radialMask * angularMask;
    float border = extra.x / max(rect.z * 0.5, 1e-3);
    if (border > 0.0)
    {
        float outerBand = smoothstep(outer - border - aaR, outer - border + aaR, r) * (1.0 - smoothstep(outer - aaR, outer + aaR, r));
        float dA = min(ang - a0, a1 - ang);
        float sideT = border / max(r, 1e-3);
        float sideBand = 1.0 - smoothstep(sideT - aaA, sideT + aaA, dA);
        float sideFade = smoothstep(inner + (outer - inner) * 0.35, outer, r);
        float bm = max(outerBand, sideBand * sideFade * 0.72) * angularMask * radialMask;
        float alpha = top.a * bm;
        return float4(top.rgb * alpha, alpha);
    }
    // The reference fill reaches full strength around 76% of the radial span, then stays flat.
    float g = saturate((r - inner) / max((outer - inner) * 0.76, 1e-3));
    float4 c = lerp(bottom, top, g);
    float alpha = c.a * mask;
    return float4(c.rgb * alpha, alpha);
}

// A line segment of constant width, anti-aliased over a pixel. With round >= half the width it is a
// capsule (round caps and joins, used for curve strokes so neighbouring segments fuse seamlessly);
// below that it is a rotated rectangle with corners rounded by round (butt ends, used for gear lines).
float4 lineMaterial(float2 p, float4 top, float4 extra, float4 prm)
{
    float2 a = prm.xy, b = prm.zw;
    float halfw = max(extra.x, 0.0);
    float2 d = b - a;
    float len = length(d);
    float dist;
    if (extra.z >= halfw - 1e-4)
    {
        float t = len > 1e-4 ? saturate(dot(p - a, d) / (len * len)) : 0.0;
        float2 closest = a + d * t;
        dist = length(p - closest) - halfw;
    }
    else
    {
        float r = min(extra.z, min(halfw, len * 0.5));
        float2 mid = (a + b) * 0.5;
        float2 dir = len > 1e-4 ? d / len : float2(1.0, 0.0);
        float2 nrm = float2(-dir.y, dir.x);
        float2 q = p - mid;
        float2 l = float2(dot(q, dir), dot(q, nrm));
        float2 h = float2(len * 0.5 - r, halfw - r);
        float2 qq = abs(l) - h;
        dist = length(max(qq, 0.0)) + min(max(qq.x, qq.y), 0.0) - r;
    }
    float cover = saturate(0.5 - dist);
    float alpha = top.a * cover;
    return float4(top.rgb * alpha, alpha);
}

float4 ps(V v) : SV_Target
{
    float4 rect = load4(v.item, 0);
    float4 cell = load4(v.item, 1);
    float4 top = load4(v.item, 2);
    float4 bottom = load4(v.item, 3);
    float4 extra = load4(v.item, 4);
    float slant = extra.x;
    float4 prm = load4(v.item, 5);
    float2 p = v.position.xy;
    // Undo a rotated text item's rotation so the glyph lookup uses its unrotated box.
    if (extra.y != 0.0)
    {
        float2 d = p - prm.xy;
        float ca = cos(extra.y), sa = sin(extra.y);
        p = prm.xy + float2(d.x * ca + d.y * sa, -d.x * sa + d.y * ca);
    }

    float4 col;
    if (cell.z == -1.0)
    {
        col = analogGauge(p, rect, prm) * prm.z;
    }
    else if (cell.z == -2.0)
    {
        col = analogNeedle(p, rect, prm) * prm.z;
    }
    else if (cell.z == -3.0)
    {
        col = digitalGauge(p, rect, prm) * prm.z;
    }
    else if (cell.z == -4.0)
    {
        col = ringMaterial(p, rect, top, bottom, prm);
    }
    else if (cell.z == -5.0)
    {
        col = wedgeMaterial(p, rect, top, bottom, extra, prm);
    }
    else if (cell.z == -6.0)
    {
        col = lineMaterial(p, top, extra, prm);
    }
    else
    {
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
            if (any(local < 0.0) || any(local > 1.0))
                return 0.0;
            float2 per = cell.zw / rect.zw; // atlas pixels a target pixel
            float2 px = cell.xy + local * cell.zw;
            // Keep every bilinear tap inside this glyph's own cell: a tap past its edge would read
            // the next glyph packed beside it in the atlas and draw a stray line along the edge.
            float2 lo = cell.xy + 0.5;
            float2 hi = cell.xy + cell.zw - 0.5;
            // A grid of taps over the pixel's footprint in the atlas: more where the glyph is shrunk more.
            uint n = (uint)clamp(ceil(max(per.x, per.y) / 1.5), 2.0, 6.0);
            cover = 0.0;
            for (uint j = 0; j < n; j++)
                for (uint i = 0; i < n; i++)
                    cover += bilinear(clamp(px + per * (float2(i + 0.5, j + 0.5) / n - 0.5), lo, hi));
            cover /= (float)(n * n);
            // Sharpen a little at small sizes.
            cover = saturate((cover - 0.5) * lerp(1.0, 1.3, saturate(per.y / 3.0)) + 0.5);
        }
        float4 c = lerp(top, bottom, t);
        float a = c.a * cover;
        col = float4(c.rgb * a, a);
    }

    if (hdr > 0.5)
    {
        float a = col.a;
        float3 straight = col.rgb / max(a, 1e-5);
        float3 lit = pow(saturate(straight), 2.2) * white;
        return float4(float3(pq(lit.r), pq(lit.g), pq(lit.b)) * a, a);
    }
    return col;
}
