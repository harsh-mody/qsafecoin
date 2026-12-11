// Round-trips payment QR codes using the exact libraries and parsing logic the web UI ships.
// Run: node tests/js/qr_roundtrip.js <address> [<address> ...]
const fs = require('fs'), path = require('path'), assert = require('assert');
const qrcode = require('../../ui/qrcode.js');
const jsQR = require('../../ui/jsqr.js');
const html = fs.readFileSync(path.join(__dirname, '../../ui/index.html'), 'utf8');
const parseURI = new Function('return (' + html.match(/function parseURI\(t\)\{[\s\S]*?\n\}/)[0].replace(/^function parseURI/, 'function') + ')')();

function render(text, px = 6, margin = 4) {            // same layout as drawQR() in the page
  const q = qrcode(0, 'M'); q.addData(text); q.make();
  const n = q.getModuleCount(), size = (n + 2 * margin) * px, data = new Uint8ClampedArray(size * size * 4).fill(255);
  for (let r = 0; r < n; r++) for (let c = 0; c < n; c++) if (q.isDark(r, c))
    for (let y = 0; y < px; y++) for (let x = 0; x < px; x++) {
      const i = (((r + margin) * px + y) * size + (c + margin) * px + x) * 4; data[i] = data[i + 1] = data[i + 2] = 0;
    }
  return { data, size };
}
let checked = 0;
for (const addr of process.argv.slice(2)) {
  for (const text of ['qsc:' + addr, 'qsc:' + addr + '?amount=1.5', addr]) {
    const { data, size } = render(text);
    const got = jsQR(data, size, size);
    assert(got, 'QR not decoded for ' + text);
    assert.strictEqual(got.data, text);
    const p = parseURI(got.data);
    assert(p && p.addr === addr, 'parseURI failed for ' + text);
    assert.strictEqual(p.amount, text.includes('amount=') ? '1.5' : null);
    checked++;
  }
}
for (const bad of ['hello', 'qsc:qsc1short', 'qsc:' + 'z'.repeat(64), 'bitcoin:bc1qar0srrr7xfkvy5l643lydnw9re59gtzzwf5mdq']) assert.strictEqual(parseURI(bad), null, bad);
console.log(`OK: ${checked} QR round-trips, junk rejected`);
