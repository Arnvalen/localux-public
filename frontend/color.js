// Conversions de couleur pour l'affichage et la préparation des scènes (calculées sur le téléphone).
// Les couleurs envoyées au service sont en chromaticité CIE 1931 (x, y), comme les clusters Matter.

const clamp = (v, lo, hi) => Math.min(hi, Math.max(lo, v));

const gammaEncode = (n) => (n <= 0.0031308 ? 12.92 * n : 1.055 * n ** (1 / 2.4) - 0.055);
const gammaDecode = (c) => (c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4);

/** Chromaticité -> sRGB 0–255, à luminosité maximale (aperçu seulement). */
export function xyToRgb({ x, y }) {
  if (!(y > 0)) return [255, 255, 255];
  const X = x / y;
  const Z = (1 - x - y) / y;
  const linear = [
    3.2406 * X - 1.5372 - 0.4986 * Z,
    -0.9689 * X + 1.8758 + 0.0415 * Z,
    0.0557 * X - 0.204 + 1.057 * Z,
  ].map((v) => Math.max(0, v));
  const max = Math.max(...linear, 1e-6);
  return linear.map((v) => Math.round(255 * gammaEncode(v / max)));
}

/** sRGB 0–255 -> chromaticité (même formule que le domaine Rust). */
export function rgbToXy([r, g, b]) {
  const [R, G, B] = [r, g, b].map((c) => gammaDecode(c / 255));
  const X = 0.4124 * R + 0.3576 * G + 0.1805 * B;
  const Y = 0.2126 * R + 0.7152 * G + 0.0722 * B;
  const Z = 0.0193 * R + 0.1192 * G + 0.9505 * B;
  const sum = X + Y + Z;
  if (sum <= 1e-6) return { x: 0.3127, y: 0.329 };
  return { x: round4(X / sum), y: round4(Y / sum) };
}

const round4 = (v) => Math.round(v * 1e4) / 1e4;

/** Température de couleur -> sRGB approché (aperçu). */
export function kelvinToRgb(kelvin) {
  const t = clamp(kelvin, 1000, 40000) / 100;
  const r = t <= 66 ? 255 : 329.698727446 * (t - 60) ** -0.1332047592;
  const g = t <= 66 ? 99.4708025861 * Math.log(t) - 161.1195681661 : 288.1221695283 * (t - 60) ** -0.0755148492;
  const b = t >= 66 ? 255 : t <= 19 ? 0 : 138.5177312231 * Math.log(t - 10) - 305.0447927307;
  return [r, g, b].map((v) => Math.round(clamp(v, 0, 255)));
}

/** Température de couleur -> chromaticité sur le lieu de Planck (Kim et al., 1667–25000 K). */
export function kelvinToXy(kelvin) {
  const T = clamp(kelvin, 1667, 25000);
  const x = T <= 4000
    ? -0.2661239e9 / T ** 3 - 0.2343589e6 / T ** 2 + 0.8776956e3 / T + 0.17991
    : -3.0258469e9 / T ** 3 + 2.1070379e6 / T ** 2 + 0.2226347e3 / T + 0.24039;
  const y = T <= 2222
    ? -1.1063814 * x ** 3 - 1.3481102 * x ** 2 + 2.18555832 * x - 0.20219683
    : T <= 4000
      ? -0.9549476 * x ** 3 - 1.37418593 * x ** 2 + 2.09137015 * x - 0.16748867
      : 3.081758 * x ** 3 - 5.8733867 * x ** 2 + 3.75112997 * x - 0.37001483;
  return { x: round4(x), y: round4(y) };
}

/** Chromaticité -> température proximale (McCamy), pour donner du blanc aux ampoules blanches. */
export function xyToKelvin({ x, y }) {
  const n = (x - 0.332) / (0.1858 - y);
  return Math.round(449 * n ** 3 + 3525 * n ** 2 + 6823.3 * n + 5520.33);
}

export function hexToRgb(hex) {
  return [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16));
}

export function rgbToHex(rgb) {
  return `#${rgb.map((v) => Math.round(v).toString(16).padStart(2, '0')).join('')}`;
}

export function hsvToRgb(h, s, v) {
  const f = (n) => {
    const k = (n + h / 60) % 6;
    return v - v * s * Math.max(0, Math.min(k, 4 - k, 1));
  };
  return [f(5), f(3), f(1)].map((c) => Math.round(c * 255));
}

export function rgbToHsv([r, g, b]) {
  const [R, G, B] = [r / 255, g / 255, b / 255];
  const max = Math.max(R, G, B);
  const d = max - Math.min(R, G, B);
  let h = 0;
  if (d > 0) {
    if (max === R) h = 60 * (((G - B) / d) % 6);
    else if (max === G) h = 60 * ((B - R) / d + 2);
    else h = 60 * ((R - G) / d + 4);
  }
  return [(h + 360) % 360, max === 0 ? 0 : d / max, max];
}

/** Luminance relative (WCAG), pour choisir une encre lisible sur une carte colorée. */
export function luminance(rgb) {
  const [r, g, b] = rgb.map((c) => gammaDecode(c / 255));
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}

export const css = (rgb) => `rgb(${rgb.map(Math.round).join(' ')})`;

/** Couleur affichée d'une lampe selon son état (mode couleur ou blanc). */
export function lampRgb(state) {
  if (state.color_mode === 'color' && state.color) return xyToRgb(state.color);
  return kelvinToRgb(state.color_temperature_k || 2700);
}

/** Couleur d'un point clé de scène, assombrie selon sa luminosité (aperçu). */
export function keyframeRgb(frame) {
  const base = frame.color ? xyToRgb(frame.color) : kelvinToRgb(frame.color_temperature_k || 2700);
  const k = frame.brightness_pct === 0 ? 0.08 : 0.3 + 0.7 * (frame.brightness_pct / 100);
  return base.map((c) => c * k);
}

/** Interpolation linéaire entre deux points clés (comme une transition native). */
export function mixKeyframes(a, b, f) {
  const lerp = (p, q) => p + (q - p) * f;
  const out = { brightness_pct: Math.round(lerp(a.brightness_pct, b.brightness_pct)) };
  if (a.color_temperature_k && b.color_temperature_k) {
    out.color_temperature_k = Math.round(lerp(a.color_temperature_k, b.color_temperature_k));
  } else {
    const p = a.color || kelvinToXy(a.color_temperature_k || 2700);
    const q = b.color || kelvinToXy(b.color_temperature_k || 2700);
    out.color = { x: lerp(p.x, q.x), y: lerp(p.y, q.y) };
  }
  return out;
}
