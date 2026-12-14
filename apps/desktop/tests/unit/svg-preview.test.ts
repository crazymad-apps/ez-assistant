import { describe, expect, it } from "vitest";
import { isSvgPreview, sanitizeSvgMarkup, svgMarkupToBase64 } from "../../src/native-bridge/resourceObjectUrl";

describe("SVG preview helpers", () => {
  it("recognizes valid svg text previews by extension and root tag", () => {
    expect(isSvgPreview("concept.svg", '<svg viewBox="0 0 100 100"><circle r="10"/></svg>')).toBe(true);
    expect(isSvgPreview("/tmp/杯子IP.SVG?v=1", '<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg"></svg>')).toBe(true);
    expect(isSvgPreview("notes.txt", "<svg></svg>")).toBe(false);
    expect(isSvgPreview("broken.svg", "not an svg")).toBe(false);
    expect(isSvgPreview("empty.svg", null)).toBe(false);
  });

  it("strips dangerous scripts/handlers and ensures dimensions and xmlns", () => {
    const raw = `<svg viewBox="0 0 640 480" onload="alert(1)">
      <script>alert('xss')</script>
      <foreignObject><div>bad</div></foreignObject>
      <a href="javascript:alert(2)"><rect width="100" height="100" onclick="steal()" /></a>
      <text x="10" y="20">吨吨獭</text>
    </svg>`;
    const clean = sanitizeSvgMarkup(raw);
    expect(clean).not.toContain("<script");
    expect(clean).not.toContain("foreignObject");
    expect(clean).not.toContain("onload");
    expect(clean).not.toContain("onclick");
    expect(clean).not.toContain("javascript:");
    expect(clean).toContain('xmlns="http://www.w3.org/2000/svg"');
    expect(clean).toContain('width="640"');
    expect(clean).toContain('height="480"');
    expect(clean).toContain("吨吨獭");
  });

  it("encodes sanitized unicode svg markup to base64", () => {
    const base64 = svgMarkupToBase64('<svg viewBox="0 0 200 100"><text>吨吨獭</text></svg>');
    const decoded = new TextDecoder().decode(Uint8Array.from(atob(base64), (ch) => ch.charCodeAt(0)));
    expect(decoded).toContain("吨吨獭");
    expect(decoded).toContain('width="200"');
  });
});
