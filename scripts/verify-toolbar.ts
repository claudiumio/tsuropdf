#!/usr/bin/env bun
// Bancada visual da toolbar. Nenhum modelo da crew lê imagem, então a prova de
// uma mudança de interface é número: esta sonda abre o app, recorta a área
// cliente, conta pixel que mudou e lê cor por ponto.
//
//   bun scripts/verify-toolbar.ts --shot [arquivo.png] [--click x,y] [--key down|up|pgdn|pgup|enter|esc]
//   bun scripts/verify-toolbar.ts --diff <a.png> <b.png> [--tolerance N]
//   bun scripts/verify-toolbar.ts --probe x,y[,x,y...] [--from arquivo.png]
//
// O shot mede a área cliente em pixel físico (DPI-aware), a mesma origem que o
// `--probe` usa. Onde o recorte mora fica anotado em `.verify/last-shot` para o
// `--probe` achar o shot mais recente sem argumento. Ver docs/design/04-bancada-visual.md.
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { dlopen, FFIType, ptr } from "bun:ffi";
import { deflateSync, inflateSync } from "node:zlib";

const ROOT = join(import.meta.dir, "..");
const WORK = join(ROOT, ".verify");
const LAST = join(WORK, "last-shot");
const SAMPLE = join(ROOT, "public", "samples", "guia-folio.pdf");

// ---------------------------------------------------------------- argumentos

const argv = process.argv.slice(2);
const opts = { tolerance: 0, from: "", fresh: false, click: "", key: "" };
const free: string[] = [];
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  if (a === "--tolerance") opts.tolerance = Number(argv[++i] ?? 0);
  else if (a === "--from") opts.from = argv[++i] ?? "";
  else if (a === "--fresh") opts.fresh = true;
  else if (a === "--click") opts.click = argv[++i] ?? "";
  else if (a === "--key") opts.key = argv[++i] ?? "";
  else if (a === "-h" || a === "--help") usage(0);
  else free.push(a);
}

function usage(code: number): never {
  const doc = [
    "uso:",
    "  bun scripts/verify-toolbar.ts --shot [arquivo.png] [--click x,y] [--key down|up|pgdn|pgup|enter|esc]",
    "  bun scripts/verify-toolbar.ts --diff <a.png> <b.png> [--tolerance N]",
    "  bun scripts/verify-toolbar.ts --probe x,y[,x,y...] [--from arquivo.png]",
    "",
    "--shot       abre (ou reaproveita) o TsuruPDF com public/samples/guia-folio.pdf e recorta a área cliente",
    "--click      com --shot, clica o ponto da área cliente antes de recortar (abre menu, escolhe linha)",
    "--key        com --shot, manda uma tecla depois do clique: down, up, pgdn, pgup, enter ou esc",
    "--diff       conta os pixels diferentes entre dois shots e desenha as caixas das diferenças",
    "--probe      imprime a cor de cada ponto no shot mais recente (ou em --from)",
    "--tolerance  canal máximo que conta como igual no --diff (padrão 0, exato)",
    "--fresh      com --shot, abre uma janela nova em vez de medir a que já está aberta",
  ].join("\n");
  console.log(doc);
  process.exit(code);
}

// ---------------------------------------------------------------- captura

/**
 * O `--shot` fala com o Windows por `bun:ffi` (user32 + GDI) e grava o PNG com
 * o codificador da casa. Nenhuma etapa compila C# em runtime: `Add-Type
 * -TypeDefinition` manda o Roslyn escrever uma DLL descartável no TEMP, e o
 * heurístico do Avira marca essa DLL como `TR/W32.MalwareX` — era isso que
 * fazia a bancada disparar "ameaça bloqueada" a cada captura. O PowerShell que
 * sobra só abre ou reaproveita o processo e lê o `MainWindowHandle`; cmdlet e
 * assembly carregado não compilam nada.
 */
const LAUNCH_PS = String.raw`
param(
  [Parameter(Mandatory=$true)][string]$Exe,
  [Parameter(Mandatory=$true)][string]$Pdf,
  [string]$WorkDir = "",
  [switch]$Fresh
)
$ErrorActionPreference = "Stop"

$proc = $null
$reused = $false
if (-not $Fresh) {
  # Com mais de uma janela aberta, medir a mais recente: é a que o --fresh acabou de subir.
  $running = @(Get-Process -Name TsuruPDF -ErrorAction SilentlyContinue | Sort-Object StartTime -Descending)
  if ($running.Count -gt 0) { $proc = $running[0]; $reused = $true }
}
if ($null -eq $proc) {
  if (-not (Test-Path $Exe)) { Write-Output "error binario ausente: $Exe"; exit 1 }
  $quoted = '"' + $Pdf + '"'
  if ($WorkDir) { $proc = Start-Process -FilePath $Exe -ArgumentList $quoted -WorkingDirectory $WorkDir -PassThru }
  else { $proc = Start-Process -FilePath $Exe -ArgumentList $quoted -PassThru }
}

$deadline = (Get-Date).AddMilliseconds(20000)
$h = 0
# O handle aparece antes do primeiro frame: a área cliente pode responder 0x0
# por um instante, e essa espera é feita do lado do Bun, com GetClientRect.
while ((Get-Date) -lt $deadline) {
  if ($proc.HasExited) { Write-Output "error o processo $($proc.Id) saiu antes de abrir a janela"; exit 1 }
  $proc.Refresh()
  $cand = $proc.MainWindowHandle
  if ($cand -ne [IntPtr]::Zero) { $h = $cand.ToInt64(); break }
  Start-Sleep -Milliseconds 120
}
if ($h -eq 0) { Write-Output "error sem janela depois de 20000ms (pid $($proc.Id))"; exit 1 }

Write-Output "pid $($proc.Id)"
Write-Output "reused $reused"
Write-Output "hwnd $h"
Write-Output "title $($proc.MainWindowTitle)"
`;

const TIMEOUT_MS = 20000;
const SETTLE_MS = 1400;

const VK: Record<string, number> = { down: 0x28, up: 0x26, pgdn: 0x22, pgup: 0x21, enter: 0x0d, esc: 0x1b };

function win32() {
  const user = dlopen("user32.dll", {
    SetProcessDPIAware: { args: [], returns: FFIType.bool },
    GetForegroundWindow: { args: [], returns: FFIType.ptr },
    SetForegroundWindow: { args: [FFIType.ptr], returns: FFIType.bool },
    GetClientRect: { args: [FFIType.ptr, FFIType.ptr], returns: FFIType.bool },
    ClientToScreen: { args: [FFIType.ptr, FFIType.ptr], returns: FFIType.bool },
    GetWindowThreadProcessId: { args: [FFIType.ptr, FFIType.ptr], returns: FFIType.u32 },
    AttachThreadInput: { args: [FFIType.u32, FFIType.u32, FFIType.bool], returns: FFIType.bool },
    IsIconic: { args: [FFIType.ptr], returns: FFIType.bool },
    ShowWindow: { args: [FFIType.ptr, FFIType.i32], returns: FFIType.bool },
    SetWindowPos: {
      args: [FFIType.ptr, FFIType.i64, FFIType.i32, FFIType.i32, FFIType.i32, FFIType.i32, FFIType.u32],
      returns: FFIType.bool,
    },
    SetCursorPos: { args: [FFIType.i32, FFIType.i32], returns: FFIType.bool },
    mouse_event: { args: [FFIType.u32, FFIType.u32, FFIType.u32, FFIType.u32, FFIType.ptr], returns: FFIType.void },
    keybd_event: { args: [FFIType.u8, FFIType.u8, FFIType.u32, FFIType.ptr], returns: FFIType.void },
    GetDC: { args: [FFIType.ptr], returns: FFIType.ptr },
    ReleaseDC: { args: [FFIType.ptr, FFIType.ptr], returns: FFIType.i32 },
  });
  const gdi = dlopen("gdi32.dll", {
    CreateCompatibleDC: { args: [FFIType.ptr], returns: FFIType.ptr },
    CreateCompatibleBitmap: { args: [FFIType.ptr, FFIType.i32, FFIType.i32], returns: FFIType.ptr },
    SelectObject: { args: [FFIType.ptr, FFIType.ptr], returns: FFIType.ptr },
    BitBlt: {
      args: [FFIType.ptr, FFIType.i32, FFIType.i32, FFIType.i32, FFIType.i32, FFIType.ptr, FFIType.i32, FFIType.i32, FFIType.u32],
      returns: FFIType.bool,
    },
    GetDIBits: {
      args: [FFIType.ptr, FFIType.ptr, FFIType.u32, FFIType.u32, FFIType.ptr, FFIType.ptr, FFIType.u32],
      returns: FFIType.i32,
    },
    DeleteObject: { args: [FFIType.ptr], returns: FFIType.bool },
    DeleteDC: { args: [FFIType.ptr], returns: FFIType.bool },
  });
  const kernel = dlopen("kernel32.dll", { GetCurrentThreadId: { args: [], returns: FFIType.u32 } });
  return { user: user.symbols, gdi: gdi.symbols, kernel: kernel.symbols };
}

type Win32 = ReturnType<typeof win32>;

/**
 * Sobe a janela para o primeiro plano. Sem o `AttachThreadInput` o Windows
 * recusa o `SetForegroundWindow` de quem não é o processo ativo, e as teclas
 * não chegam ao app.
 */
function activate(w: Win32, hwnd: bigint): void {
  if (w.user.IsIconic(hwnd)) w.user.ShowWindow(hwnd, 9);
  const fgThread = w.user.GetWindowThreadProcessId(w.user.GetForegroundWindow(), ptr(new Int32Array(1)));
  const me = w.kernel.GetCurrentThreadId();
  w.user.AttachThreadInput(me, fgThread, true);
  w.user.SetForegroundWindow(hwnd);
  w.user.AttachThreadInput(me, fgThread, false);
}

/**
 * Recorta a área cliente do screen DC. `BitBlt` com `SRCCOPY` é o mesmo caminho
 * que o `Graphics.CopyFromScreen` usava; o encoder do PNG muda, o pixel não.
 */
function grab(w: Win32, x: number, y: number, width: number, height: number): Uint8Array {
  const screen = w.user.GetDC(0);
  const mem = w.gdi.CreateCompatibleDC(screen);
  const bmp = w.gdi.CreateCompatibleBitmap(screen, width, height);
  if (!screen || !mem || !bmp) throw new Error("GDI não criou o bitmap de captura");
  const old = w.gdi.SelectObject(mem, bmp);
  try {
    if (!w.gdi.BitBlt(mem, 0, 0, width, height, screen, x, y, 0x00cc0020)) throw new Error("BitBlt falhou");
    // DIB top-down: biHeight negativo. O GetDIBits exige o bitmap fora do DC.
    const info = Buffer.alloc(40);
    info.writeUInt32LE(40, 0);
    info.writeInt32LE(width, 4);
    info.writeInt32LE(-height, 8);
    info.writeUInt16LE(1, 12);
    info.writeUInt16LE(32, 14);
    const bits = Buffer.alloc(width * height * 4);
    w.gdi.SelectObject(mem, old);
    if (w.gdi.GetDIBits(mem, bmp, 0, height, ptr(bits), ptr(info), 0) !== height) throw new Error("GetDIBits falhou");
    // BGRA (DIB) -> RGBA (PNG e --diff).
    const px = new Uint8Array(width * height * 4);
    for (let i = 0; i < width * height; i++) {
      const o = i * 4;
      px[o] = bits[o + 2];
      px[o + 1] = bits[o + 1];
      px[o + 2] = bits[o];
      px[o + 3] = 255;
    }
    return px;
  } finally {
    w.gdi.DeleteObject(bmp);
    w.gdi.DeleteDC(mem);
    w.user.ReleaseDC(0, screen);
  }
}

/**
 * Janela acelerada (D3D/wgpu) pode devolver frame preto pelo GDI. Uma bancada
 * que mede preto em silêncio é pior que uma que falha: quatro cantos pretos não
 * são um estado válido do app, então a captura é recusada.
 */
export function rejectBlackFrame(img: Img): void {
  const black = (x: number, y: number) => {
    const o = (y * img.w + x) * 4;
    return img.px[o] === 0 && img.px[o + 1] === 0 && img.px[o + 2] === 0;
  };
  if (
    [
      [0, 0],
      [img.w - 1, 0],
      [0, img.h - 1],
      [img.w - 1, img.h - 1],
    ].every(([x, y]) => black(x, y))
  ) {
    throw new Error("os quatro cantos vieram pretos — o GDI não leu o frame (janela acelerada ou ocluída?)");
  }
}

function findExe(): string {
  const target = process.env.CARGO_TARGET_DIR ?? join(ROOT, "target");
  const dirs = [join(target, "debug"), join(target, "release"), join(ROOT, "target", "debug"), join(ROOT, "target", "release")];
  for (const d of dirs) for (const name of ["TsuruPDF.exe", "TsuruPDF"]) {
    const p = join(d, name);
    if (existsSync(p)) return p;
  }
  console.error(
    `não achei o binário. Compile antes de medir:\n\n  cargo build -p tsuro\n\nele sai em target/debug/TsuruPDF.exe.`,
  );
  process.exit(1);
}

async function shot(asked: string | undefined): Promise<void> {
  if (process.platform !== "win32") {
    console.error(
      "o --shot abre a janela e recorta a área cliente só no Windows (user32 + GDI via bun:ffi).\n" +
        "No macOS capture a janela com o `screencapture` do sistema e use --diff/--probe no PNG, que são puros.",
    );
    process.exit(1);
  }
  const out = resolve(asked ?? join(WORK, "shot.png"));
  mkdirSync(dirname(out), { recursive: true });
  mkdirSync(WORK, { recursive: true });
  const ps1 = join(WORK, "launch.ps1");
  writeFileSync(ps1, LAUNCH_PS);

  const args = [
    "-NoProfile",
    "-NonInteractive",
    "-ExecutionPolicy",
    "Bypass",
    "-File",
    ps1,
    "-Exe",
    findExe(),
    "-Pdf",
    SAMPLE,
    "-WorkDir",
    ROOT,
  ];
  if (opts.fresh) args.push("-Fresh");

  const run = Bun.spawnSync(["powershell", ...args], { stdout: "pipe", stderr: "pipe" });
  const text = new TextDecoder().decode(run.stdout).trim();
  const err = new TextDecoder().decode(run.stderr).trim();
  const lines = text.split(/\r?\n/).filter(Boolean);
  const bad = lines.find((l) => l.startsWith("error "));
  if (bad) {
    console.error(`captura falhou: ${bad.slice(6)}`);
    if (err) console.error(err);
    process.exit(1);
  }
  if (run.exitCode !== 0) {
    console.error(`captura falhou (exit ${run.exitCode})\n${text}\n${err}`);
    process.exit(1);
  }
  const field = (name: string) => lines.find((l) => l.startsWith(`${name} `))?.slice(name.length + 1) ?? "";
  const pid = Number(field("pid"));
  let hwnd = BigInt(field("hwnd"));
  const title = field("title");
  const reused = field("reused") === "True";

  const w = win32();
  w.user.SetProcessDPIAware();
  activate(w, hwnd);
  await Bun.sleep(SETTLE_MS);

  const rect = new Int32Array(4);
  let width = 0;
  let height = 0;
  let checked = Date.now();
  const deadline = Date.now() + TIMEOUT_MS;
  while (!w.user.GetClientRect(hwnd, ptr(rect)) || (width = rect[2] - rect[0]) <= 0 || (height = rect[3] - rect[1]) <= 0) {
    if (Date.now() >= deadline) {
      console.error(`captura falhou: area cliente vazia depois de ${TIMEOUT_MS}ms (pid ${pid})`);
      process.exit(1);
    }
    // O `MainWindowHandle` pode trocar quando a janela real substitui a primeira
    // (o app cria a superfície depois). Relê de vez em quando em vez de insistir
    // num handle que já morreu.
    if (Date.now() - checked > 1500) {
      checked = Date.now();
      const now = Number(Bun.spawnSync(["powershell", "-NoProfile", "-NonInteractive", "-Command", `(Get-Process -Id ${pid} -ErrorAction SilentlyContinue).MainWindowHandle`], { stdout: "pipe", stderr: "pipe" }).stdout.toString().trim());
      if (now > 0 && BigInt(now) !== hwnd) {
        hwnd = BigInt(now);
        activate(w, hwnd);
        await Bun.sleep(SETTLE_MS);
      }
    }
    await Bun.sleep(120);
  }

  // O terminal que roda este comando fica na frente da janela do app. HWND_TOPMOST
  // sobe a janela na ordem Z sem depender do direito de assumir o primeiro plano.
  const raised = w.user.SetWindowPos(hwnd, -1n, 0, 0, 0, 0, 0x0043);
  const pt = new Int32Array(2);
  try {
    await Bun.sleep(400);
    if (!w.user.ClientToScreen(hwnd, ptr(pt))) throw new Error("ClientToScreen falhou");

    if (opts.click) {
      const [cx, cy] = opts.click.split(",").map(Number);
      const cp = new Int32Array([cx, cy]);
      if (!w.user.ClientToScreen(hwnd, ptr(cp))) throw new Error("ClientToScreen falhou no clique");
      w.user.SetCursorPos(cp[0], cp[1]);
      await Bun.sleep(150);
      w.user.mouse_event(0x0002, 0, 0, 0, 0);
      await Bun.sleep(60);
      w.user.mouse_event(0x0004, 0, 0, 0, 0);
      // Ponteiro longe da lista: hover parado não entra na medida.
      w.user.SetCursorPos(pt[0] + width - 2, pt[1] + height - 2);
      await Bun.sleep(500);
    }

    if (opts.key) {
      const vk = VK[opts.key.toLowerCase()];
      if (vk === undefined) throw new Error(`tecla desconhecida: ${opts.key}`);
      w.user.keybd_event(vk, 0, 0, 0);
      await Bun.sleep(60);
      w.user.keybd_event(vk, 0, 2, 0);
      await Bun.sleep(400);
    }

    const img = { w: width, h: height, px: grab(w, pt[0], pt[1], width, height) };
    rejectBlackFrame(img);
    writeFileSync(out, encodePng(img));
  } finally {
    // Mesmo com a captura recusada, a janela volta à ordem Z normal.
    w.user.SetWindowPos(hwnd, -2n, 0, 0, 0, 0, 0x0043);
  }

  console.log(`title ${title}`);
  console.log(`client ${width}x${height} at ${pt[0]},${pt[1]}`);
  writeFileSync(LAST, out);
  console.log(`saved ${out}`);
  console.log(reused ? "janela reaproveitada (use --fresh para uma nova)" : "janela nova");
  if (!raised) console.log("atenção: não consegui subir a janela na ordem Z; outra janela pode estar por cima");
}

// ---------------------------------------------------------------- PNG

export type Img = { w: number; h: number; px: Uint8Array };

function paeth(a: number, b: number, c: number): number {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}

/** Lê PNG 8-bit (cinza, cinza+alfa, RGB, RGBA), sem entrelaçamento, como RGBA. */
export function readPng(path: string): Img {
  const buf = readFileSync(path);
  if (buf.length < 8 || buf.readUInt32BE(0) !== 0x89504e47) throw new Error(`${path} não é PNG`);
  let off = 8;
  let w = 0, h = 0, depth = 0, color = 0;
  const idat: Uint8Array[] = [];
  while (off + 8 <= buf.length) {
    const len = buf.readUInt32BE(off);
    const type = buf.toString("ascii", off + 4, off + 8);
    const data = buf.subarray(off + 8, off + 8 + len);
    if (type === "IHDR") {
      w = data.readUInt32BE(0);
      h = data.readUInt32BE(4);
      depth = data[8];
      color = data[9];
      if (data[12] !== 0) throw new Error(`${path}: PNG entrelaçado não é suportado`);
    } else if (type === "IDAT") idat.push(data);
    else if (type === "IEND") break;
    off += 12 + len;
  }
  const channels = color === 0 ? 1 : color === 2 ? 3 : color === 4 ? 2 : color === 6 ? 4 : 0;
  if (!channels) throw new Error(`${path}: tipo de cor PNG ${color} não é suportado`);
  if (depth !== 8) throw new Error(`${path}: PNG de ${depth} bits não é suportado (só 8)`);

  const raw = inflateSync(Buffer.concat(idat));
  const stride = w * channels;
  const flat = new Uint8Array(stride * h);
  let pos = 0;
  for (let y = 0; y < h; y++) {
    const filter = raw[pos++];
    const row = y * stride;
    const prev = row - stride;
    for (let i = 0; i < stride; i++) {
      const x = raw[pos + i];
      const a = i >= channels ? flat[row + i - channels] : 0;
      const b = y > 0 ? flat[prev + i] : 0;
      const c = y > 0 && i >= channels ? flat[prev + i - channels] : 0;
      const v = filter === 0 ? x : filter === 1 ? x + a : filter === 2 ? x + b : filter === 3 ? x + ((a + b) >> 1) : filter === 4 ? x + paeth(a, b, c) : NaN;
      if (Number.isNaN(v)) throw new Error(`${path}: filtro PNG ${filter} desconhecido na linha ${y}`);
      flat[row + i] = v & 0xff;
    }
    pos += stride;
  }

  const px = new Uint8Array(w * h * 4);
  for (let i = 0, o = 0; i < w * h; i++, o += 4) {
    const s = i * channels;
    if (channels === 1) { px[o] = px[o + 1] = px[o + 2] = flat[s]; px[o + 3] = 255; }
    else if (channels === 2) { px[o] = px[o + 1] = px[o + 2] = flat[s]; px[o + 3] = flat[s + 1]; }
    else if (channels === 3) { px[o] = flat[s]; px[o + 1] = flat[s + 1]; px[o + 2] = flat[s + 2]; px[o + 3] = 255; }
    else { px[o] = flat[s]; px[o + 1] = flat[s + 1]; px[o + 2] = flat[s + 2]; px[o + 3] = flat[s + 3]; }
  }
  return { w, h, px };
}

export function encodePng(img: Img): Buffer {
  const stride = img.w * 4;
  const raw = Buffer.alloc((stride + 1) * img.h);
  for (let y = 0; y < img.h; y++) {
    raw[y * (stride + 1)] = 0;
    Buffer.from(img.px.buffer, img.px.byteOffset + y * stride, stride).copy(raw, y * (stride + 1) + 1);
  }
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(img.w, 0);
  ihdr.writeUInt32BE(img.h, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  const chunk = (type: string, data: Buffer): Buffer => {
    const body = Buffer.concat([Buffer.from(type, "ascii"), data]);
    const head = Buffer.alloc(4);
    head.writeUInt32BE(data.length, 0);
    const sum = Buffer.alloc(4);
    sum.writeUInt32BE(Bun.hash.crc32(body) >>> 0, 0);
    return Buffer.concat([head, body, sum]);
  };
  return Buffer.concat([
    Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]),
    chunk("IHDR", ihdr),
    chunk("IDAT", deflateSync(raw)),
    chunk("IEND", Buffer.alloc(0)),
  ]);
}

const hex = (px: Uint8Array, o: number): string =>
  "#" + [px[o], px[o + 1], px[o + 2]].map((v) => v.toString(16).padStart(2, "0").toUpperCase()).join("");

// ---------------------------------------------------------------- diff

/** Duas linhas com diferença separadas por até este tanto de linhas iguais são a mesma caixa. */
const BAND_GAP = 4;

function diffPath(a: string, b: string): void {
  const ia = readPng(a);
  const ib = readPng(b);
  if (ia.w !== ib.w || ia.h !== ib.h) {
    console.error(`tamanhos diferentes: ${ia.w}x${ia.h} (${a}) contra ${ib.w}x${ib.h} (${b}) — recapture os dois na mesma janela`);
    process.exit(2);
  }
  const rows = new Uint32Array(ia.h);
  let count = 0, maxDelta = 0;
  let minX = Infinity, minY = Infinity, maxX = -1, maxY = -1;
  const samples: string[] = [];
  for (let y = 0; y < ia.h; y++) {
    for (let x = 0; x < ia.w; x++) {
      const o = (y * ia.w + x) * 4;
      const d = Math.max(
        Math.abs(ia.px[o] - ib.px[o]),
        Math.abs(ia.px[o + 1] - ib.px[o + 1]),
        Math.abs(ia.px[o + 2] - ib.px[o + 2]),
      );
      if (d <= opts.tolerance) continue;
      count++;
      rows[y]++;
      if (d > maxDelta) maxDelta = d;
      if (x < minX) minX = x;
      if (x > maxX) maxX = x;
      if (y < minY) minY = y;
      if (y > maxY) maxY = y;
      if (samples.length < 5) samples.push(`  ${x},${y} ${hex(ia.px, o)} -> ${hex(ib.px, o)}`);
    }
  }

  const total = ia.w * ia.h;
  if (count === 0) {
    console.log(`diff 0 px em ${ia.w}x${ia.h} — idênticos (tolerância ${opts.tolerance})`);
    return;
  }
  console.log(`diff ${count} px de ${total} (${((count / total) * 100).toFixed(2)}%)  canal máx ${maxDelta}  ${ia.w}x${ia.h}`);
  console.log(`bbox (${minX},${minY})-(${maxX},${maxY})`);

  // caixas: faixas de linhas com diferença, fundidas quando o vão é do tamanho de um traço
  const bands: Array<{ y0: number; y1: number; px: number; x0: number; x1: number }> = [];
  for (let y = 0; y < ia.h; y++) {
    if (!rows[y]) continue;
    const last = bands[bands.length - 1];
    if (last && y - last.y1 <= BAND_GAP) { last.y1 = y; last.px += rows[y]; }
    else bands.push({ y0: y, y1: y, px: rows[y], x0: Infinity, x1: -1 });
  }
  for (const band of bands) {
    for (let y = band.y0; y <= band.y1; y++) {
      if (!rows[y]) continue;
      for (let x = 0; x < ia.w; x++) {
        const o = (y * ia.w + x) * 4;
        const d = Math.max(
          Math.abs(ia.px[o] - ib.px[o]),
          Math.abs(ia.px[o + 1] - ib.px[o + 1]),
          Math.abs(ia.px[o + 2] - ib.px[o + 2]),
        );
        if (d <= opts.tolerance) continue;
        if (x < band.x0) band.x0 = x;
        if (x > band.x1) band.x1 = x;
      }
    }
  }
  console.log(`caixas ${bands.length}`);
  bands.slice(0, 12).forEach((b, i) => console.log(`  ${i + 1}: (${b.x0},${b.y0})-(${b.x1},${b.y1})  ${b.y1 - b.y0 + 1} linhas  ${b.px} px`));
  if (bands.length > 12) console.log(`  … e mais ${bands.length - 12} faixas`);
  console.log("amostra:");
  for (const s of samples) console.log(s);
}

// ---------------------------------------------------------------- probe

function probe(arg: string): void {
  const path = opts.from ? resolve(opts.from) : existsSync(LAST) ? readFileSync(LAST, "utf8").trim() : "";
  if (!path || !existsSync(path)) {
    console.error("sem shot para sondar. Rode --shot primeiro, ou passe --from <arquivo.png>.");
    process.exit(1);
  }
  const img = readPng(path);
  console.log(`shot ${path}  ${img.w}x${img.h}`);
  const pts: Array<number[]> = [];
  const re = /(\d+)\s*,\s*(\d+)/g;
  for (let m = re.exec(arg); m; m = re.exec(arg)) pts.push([Number(m[1]), Number(m[2])]);
  if (!pts.length) {
    console.error(`nenhum ponto em "${arg}" (use x,y[,x,y...])`);
    process.exit(1);
  }
  for (const [x, y] of pts) {
    if (x >= img.w || y >= img.h) {
      console.error(`ponto ${x},${y} fora do shot ${img.w}x${img.h}`);
      process.exit(1);
    }
    const o = (y * img.w + x) * 4;
    console.log(`${x},${y} ${hex(img.px, o)} rgb(${img.px[o]}, ${img.px[o + 1]}, ${img.px[o + 2]})`);
  }
}

// ---------------------------------------------------------------- modo

const take = (flag: string): string[] => {
  const i = free.indexOf(flag);
  if (i < 0) usage(1);
  return free.slice(i + 1);
};

async function main(): Promise<void> {
  try {
    if (free[0] === "--shot") await shot(take("--shot")[0]);
    else if (free[0] === "--diff") {
      const [a, b] = take("--diff");
      if (!a || !b) usage(1);
      diffPath(resolve(a), resolve(b));
    } else if (free[0] === "--probe") {
      const arg = take("--probe")[0];
      if (!arg) usage(1);
      probe(arg);
    } else usage(1);
  } catch (e) {
    console.error(`erro: ${(e as Error).message}`);
    process.exit(1);
  }
}

// Importar o módulo (no `bun test`) não pode rodar o CLI.
if (import.meta.main) await main();
