import { mkdir, mkdtemp, rename, rm } from 'node:fs/promises';
import path from 'node:path';

const root = path.resolve(import.meta.dir, '..');
process.chdir(root);
if (process.platform !== 'darwin') {
  throw new Error('README screenshots require macOS.');
}

const buildDir = path.join(root, 'target/screenshots');
await mkdir(buildDir, { recursive: true });
const temporary = await mkdtemp(path.join(buildDir, 'capture-'));
const output = path.join(root, 'assets/screenshots/popover.svg');
const iconPath = path.join(root, 'AppIcon.icns');

let child: ReturnType<typeof Bun.spawn> | undefined;
let cleanupPromise: Promise<void> | undefined;
const generationFinished = Promise.withResolvers<boolean>();

function checkInterrupted() {
  if (cleanupPromise) {
    throw new Error('Screenshot generation was interrupted.');
  }
}

function kill(pid: number) {
  try {
    process.kill(pid, 'SIGTERM');
  } catch (error) {
    if (!(error instanceof Error) || !('code' in error) || error.code !== 'ESRCH') {
      throw error;
    }
  }
}

async function cleanup() {
  cleanupPromise ??= (async () => {
    try {
      if (child && child.exitCode === null) {
        kill(-child.pid);
        await child.exited;
      }
    } finally {
      await generationFinished.promise;
      await rm(temporary, { force: true, recursive: true });
    }
  })();
  await cleanupPromise;
}

for (const [signal, code] of [
  ['SIGINT', 130],
  ['SIGTERM', 143],
] as const) {
  process.once(signal, () => {
    void (async () => {
      try {
        await cleanup();
      } finally {
        process.exit(code);
      }
    })();
  });
}

async function run(command: string[]) {
  checkInterrupted();
  const running = Bun.spawn(command, {
    detached: true,
    env: {
      ...process.env,
      LANG: 'en_US.UTF-8',
      LC_ALL: 'en_US.UTF-8',
    },
    stderr: 'inherit',
    stdout: 'pipe',
  });
  child = running;
  const [code, stdout] = await Promise.all([running.exited, new Response(running.stdout).text()]);
  checkInterrupted();
  if (code !== 0) {
    throw new Error(`${command.join(' ')} exited with ${code}\n${stdout}`);
  }
  return stdout.trim();
}

function readPngSize(png: Buffer): { width: number; height: number } {
  const sig = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  if (png.length < 24 || !png.subarray(0, 8).equals(sig)) {
    throw new Error('Invalid PNG output from screenshot example.');
  }
  return {
    width: png.readUInt32BE(16),
    height: png.readUInt32BE(20),
  };
}

function popoverSilhouettePath(
  x0: number,
  y0: number,
  width: number,
  height: number,
  cr: number,
  arrowX: number,
  arrowW: number,
  arrowH: number
): string {
  const x1 = x0 + width;
  const y1 = y0 + height;
  const halfW = arrowW / 2;
  const tipR = 5.2;
  return [
    `M ${x0 + cr} ${y0}`,
    `L ${arrowX - halfW} ${y0}`,
    `C ${arrowX - halfW * 0.45} ${y0} ${arrowX - tipR * 2.1} ${y0 - arrowH + 6} ${arrowX - tipR} ${y0 - arrowH + 2}`,
    `Q ${arrowX} ${y0 - arrowH - 0.8} ${arrowX + tipR} ${y0 - arrowH + 2}`,
    `C ${arrowX + tipR * 2.1} ${y0 - arrowH + 6} ${arrowX + halfW * 0.45} ${y0} ${arrowX + halfW} ${y0}`,
    `L ${x1 - cr} ${y0}`,
    `A ${cr} ${cr} 0 0 1 ${x1} ${y0 + cr}`,
    `L ${x1} ${y1 - cr}`,
    `A ${cr} ${cr} 0 0 1 ${x1 - cr} ${y1}`,
    `L ${x0 + cr} ${y1}`,
    `A ${cr} ${cr} 0 0 1 ${x0} ${y1 - cr}`,
    `L ${x0} ${y0 + cr}`,
    `A ${cr} ${cr} 0 0 1 ${x0 + cr} ${y0}`,
    'Z',
  ].join(' ');
}

// oxlint-disable-next-line max-lines-per-function -- SVG template composes the static frame
function buildSvg(
  popoverPng: Buffer,
  menubarPng: Buffer
): {
  svg: string;
  width: number;
  height: number;
} {
  const scale = 2;
  const pop = readPngSize(popoverPng);
  const bar = readPngSize(menubarPng);

  const menuBarH = bar.height;
  const arrowGap = 4 * scale;
  const arrowH = 10 * scale;
  const arrowW = 30 * scale;
  const bottomPad = 56 * scale;
  const cornerRadius = 16 * scale;
  const frameRadius = 36;

  const width = bar.width;
  const height = menuBarH + arrowGap + arrowH + pop.height + bottomPad;
  const popX = Math.round((width - pop.width) / 2);
  const popY = menuBarH + arrowGap + arrowH;
  const arrowX = width / 2;
  const shapePath = popoverSilhouettePath(
    popX,
    popY,
    pop.width,
    pop.height,
    cornerRadius,
    arrowX,
    arrowW,
    arrowH
  );

  const svg = `<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="${width}" height="${height}" viewBox="0 0 ${width} ${height}" fill="none">
  <title>T3Usage macOS menu bar popover</title>
  <desc>T3Usage menu bar popover showing sample usage limits for Codex, Antigravity, and Claude.</desc>
  <defs>
    <clipPath id="frame-clip"><rect width="${width}" height="${height}" rx="${frameRadius}" /></clipPath>
    <clipPath id="menubar-clip"><rect width="${width}" height="${menuBarH}" /></clipPath>
    <clipPath id="popover-clip"><path d="${shapePath}" /></clipPath>
    <radialGradient id="glow-indigo" cx="0" cy="0" r="1" gradientUnits="userSpaceOnUse" gradientTransform="translate(${(width * 0.14).toFixed(1)} ${(height * 0.06).toFixed(1)}) scale(${(width * 0.7).toFixed(1)} ${(height * 0.72).toFixed(1)})">
      <stop offset="0" stop-color="#3d4a8f" stop-opacity="0.85" />
      <stop offset="1" stop-color="#3d4a8f" stop-opacity="0" />
    </radialGradient>
    <radialGradient id="glow-plum" cx="0" cy="0" r="1" gradientUnits="userSpaceOnUse" gradientTransform="translate(${(width * 0.92).toFixed(1)} ${(height * 0.94).toFixed(1)}) scale(${(width * 0.68).toFixed(1)} ${(height * 0.68).toFixed(1)})">
      <stop offset="0" stop-color="#4f336b" stop-opacity="0.72" />
      <stop offset="1" stop-color="#4f336b" stop-opacity="0" />
    </radialGradient>
    <radialGradient id="glow-teal" cx="0" cy="0" r="1" gradientUnits="userSpaceOnUse" gradientTransform="translate(${(width * 0.82).toFixed(1)} ${(height * 0.15).toFixed(1)}) scale(${(width * 0.45).toFixed(1)} ${(height * 0.45).toFixed(1)})">
      <stop offset="0" stop-color="#244061" stop-opacity="0.45" />
      <stop offset="1" stop-color="#244061" stop-opacity="0" />
    </radialGradient>
    <linearGradient id="popover-sheen" x1="0" y1="${popY - arrowH}" x2="0" y2="${popY + 80}" gradientUnits="userSpaceOnUse">
      <stop offset="0" stop-color="#ffffff" stop-opacity="0.055" />
      <stop offset="1" stop-color="#ffffff" stop-opacity="0" />
    </linearGradient>
    <filter id="glass-blur" x="-15%" y="-15%" width="130%" height="130%" color-interpolation-filters="sRGB">
      <feGaussianBlur stdDeviation="28" edgeMode="duplicate" />
    </filter>
    <filter id="popover-shadow" x="-30%" y="-30%" width="160%" height="180%" color-interpolation-filters="sRGB">
      <feDropShadow dx="0" dy="44" stdDeviation="36" flood-color="#000000" flood-opacity="0.48" />
      <feDropShadow dx="0" dy="14" stdDeviation="14" flood-color="#000000" flood-opacity="0.34" />
    </filter>
    <g id="backdrop">
      <rect width="${width}" height="${height}" fill="#161822" />
      <rect width="${width}" height="${height}" fill="url(#glow-indigo)" />
      <rect width="${width}" height="${height}" fill="url(#glow-plum)" />
      <rect width="${width}" height="${height}" fill="url(#glow-teal)" />
    </g>
  </defs>
  <g clip-path="url(#frame-clip)">
    <use xlink:href="#backdrop" />
    <g clip-path="url(#menubar-clip)">
      <use xlink:href="#backdrop" filter="url(#glass-blur)" />
      <rect width="${width}" height="${menuBarH}" fill="#1a1c29" fill-opacity="0.48" />
    </g>
    <rect y="${menuBarH - 1}" width="${width}" height="1" fill="#ffffff" fill-opacity="0.09" />
    <image width="${bar.width}" height="${bar.height}" xlink:href="data:image/png;base64,${menubarPng.toString('base64')}" />
    <path d="${shapePath}" fill="#1f2027" filter="url(#popover-shadow)" />
    <g clip-path="url(#popover-clip)">
      <use xlink:href="#backdrop" filter="url(#glass-blur)" />
      <rect x="${popX}" y="${popY - arrowH}" width="${pop.width}" height="${pop.height + arrowH}" fill="#22232a" fill-opacity="0.8" />
      <rect x="${popX}" y="${popY - arrowH}" width="${pop.width}" height="${pop.height + arrowH}" fill="url(#popover-sheen)" />
      <image x="${popX}" y="${popY}" width="${pop.width}" height="${pop.height}" xlink:href="data:image/png;base64,${popoverPng.toString('base64')}" />
    </g>
    <path d="${shapePath}" stroke="#000000" stroke-opacity="0.35" stroke-width="3" />
    <path d="${shapePath}" stroke="#c7d1f5" stroke-opacity="0.18" stroke-width="2" />
  </g>
  <rect x="1" y="1" width="${width - 2}" height="${height - 2}" rx="${frameRadius - 1}" stroke="#a8b4e6" stroke-opacity="0.14" stroke-width="2" />
</svg>
`;
  return { svg, width, height };
}

try {
  await run([
    'cargo',
    'run',
    '--locked',
    '--quiet',
    '--example',
    'screenshot',
    '--features',
    'screenshot',
    '--',
    temporary,
    iconPath,
    '-AppleLanguages',
    '(en)',
    '-AppleLocale',
    'en_US',
    '-AppleTextDirection',
    'NO',
    '-NSForceRightToLeftWritingDirection',
    'NO',
    '-AppleFontSmoothing',
    '1',
    '-CGFontRenderingFontSmoothingDisabled',
    'NO',
    '-AppleShowScrollBars',
    'Automatic',
    '-AppleAccentColor',
    '4',
    '-increaseContrast',
    'NO',
    '-reduceTransparency',
    'NO',
    '-differentiateWithoutColor',
    'NO',
  ]);
  const [popoverPng, menubarPng] = await Promise.all([
    Bun.file(path.join(temporary, 'popover.png')).arrayBuffer(),
    Bun.file(path.join(temporary, 'menubar.png')).arrayBuffer(),
  ]);
  const { svg, width, height } = buildSvg(Buffer.from(popoverPng), Buffer.from(menubarPng));
  await mkdir(path.dirname(output), { recursive: true });
  if ((await Bun.file(output).exists()) && (await Bun.file(output).text()) === svg) {
    console.log(`assets/screenshots/popover.svg is unchanged (${width}x${height}).`);
  } else {
    const staged = path.join(temporary, 'popover.svg');
    await Bun.write(staged, svg);
    checkInterrupted();
    await rename(staged, output);
    console.log(`Updated assets/screenshots/popover.svg (${width}x${height}, 1x ${width / 2}pt).`);
  }
} finally {
  generationFinished.resolve(true);
  await cleanup();
}
