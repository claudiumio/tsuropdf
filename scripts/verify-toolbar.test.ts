import { describe, expect, test } from "bun:test";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { encodePng, readPng, rejectBlackFrame } from "./verify-toolbar.ts";

const crc = (bytes: Uint8Array) => Bun.hash.crc32(bytes) >>> 0;

describe("encodePng", () => {
  test("IHDR/IDAT/IEND com CRC certo e pixels de volta iguais", () => {
    const w = 3;
    const h = 2;
    const px = new Uint8Array(w * h * 4);
    for (let i = 0; i < w * h; i++) {
      px[i * 4] = i * 10;
      px[i * 4 + 1] = 255 - i * 10;
      px[i * 4 + 2] = (i * 37) & 0xff;
      px[i * 4 + 3] = 255;
    }
    const png = encodePng({ w, h, px });

    const types: string[] = [];
    for (let off = 8; off < png.length; ) {
      const len = png.readUInt32BE(off);
      expect(png.readUInt32BE(off + 8 + len)).toBe(crc(png.subarray(off + 4, off + 8 + len)));
      types.push(png.toString("ascii", off + 4, off + 8));
      off += 12 + len;
    }
    expect(types).toEqual(["IHDR", "IDAT", "IEND"]);
    expect(png.readUInt32BE(16)).toBe(w);
    expect(png.readUInt32BE(20)).toBe(h);
    expect(png[24]).toBe(8); // profundidade
    expect(png[25]).toBe(6); // RGBA
    expect(png[28]).toBe(0); // sem entrelaçamento
    expect(png.readUInt32BE(png.length - 4)).toBe(0xae426082); // CRC do IEND

    const dir = mkdtempSync(join(tmpdir(), "tsuro-png-"));
    const file = join(dir, "synthetic.png");
    try {
      writeFileSync(file, png);
      const img = readPng(file);
      expect(img.w).toBe(w);
      expect(img.h).toBe(h);
      expect(img.px.length).toBe(w * h * 4);
      expect(Array.from(img.px)).toEqual(Array.from(px));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("rejectBlackFrame", () => {
  test("recusa quatro cantos pretos e aceita um frame com cor", () => {
    expect(() => rejectBlackFrame({ w: 4, h: 4, px: new Uint8Array(4 * 4 * 4) })).toThrow(/pretos/);
    const colored = new Uint8Array(4 * 4 * 4);
    colored[0] = 1;
    expect(() => rejectBlackFrame({ w: 4, h: 4, px: colored })).not.toThrow();
  });

  test("não recusa o chrome mais escuro (#181818) nos quatro cantos", () => {
    const px = new Uint8Array(4 * 4 * 4);
    for (const [x, y] of [
      [0, 0],
      [3, 0],
      [0, 3],
      [3, 3],
    ]) {
      const o = (y * 4 + x) * 4;
      px[o] = px[o + 1] = px[o + 2] = 0x18;
      px[o + 3] = 255;
    }
    expect(() => rejectBlackFrame({ w: 4, h: 4, px })).not.toThrow();
  });
});
