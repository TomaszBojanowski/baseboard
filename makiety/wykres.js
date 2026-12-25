// SPDX-License-Identifier: GPL-3.0-or-later

// Fan curve chart of the page "Curve Details", drawn as SVG at the pixel
// size of its box, so that text keeps its real size.
//
// The controller interpolates linearly between the points (seen on MS-7E61:
// SYS_FAN1 at 46 °C ran 98/255, a straight line between its points gives
// 97.6), so the curve is straight segments with round joins. A spline would
// show duty cycles the fan never gets. Outside the end points the controller
// holds the end values; those parts are dashed.

(function () {
  const NB = " ";
  // 0–255 to the percent shown in the interface (§3.5): round half up.
  const pct = v => Math.floor(v * 100 / 255 + 0.5);
  const f1 = v => v.toLocaleString("pl-PL", { minimumFractionDigits: 1, maximumFractionDigits: 1 });

  const ctx = document.createElement("canvas").getContext("2d");
  function textWidth(text, size, weight = 400) {
    ctx.font = `${weight} ${size}px "Adwaita Sans", Cantarell, sans-serif`;
    return ctx.measureText(text).width;
  }

  // Duty cycle (0–255, not rounded) of a curve at a temperature.
  function dutyAt(points, t) {
    if (t <= points[0][0]) return points[0][1];
    for (let i = 1; i < points.length; i++) {
      const [t0, d0] = points[i - 1];
      const [t1, d1] = points[i];
      if (t <= t1) return t1 === t0 ? d1 : d0 + (d1 - d0) * (t - t0) / (t1 - t0);
    }
    return points[points.length - 1][1];
  }

  // Runs of equal consecutive points, as [first, last] indices.
  function groups(points) {
    const out = [];
    for (let i = 0; i < points.length; i++) {
      const last = out[out.length - 1];
      if (last && points[i][0] === points[last[1]][0] && points[i][1] === points[last[1]][1]) last[1] = i;
      else out.push([i, i]);
    }
    return out;
  }

  // A text label with a background, so that it stays readable over the
  // hatched zone and the grid.
  function label(x, y, text, size, cls) {
    const w = textWidth(text, size);
    return `<rect x="${x - 4}" y="${y - size}" width="${w + 8}" height="${size + 6}" rx="4" class="lbg"/>` +
      `<text class="${cls}" x="${x}" y="${y}" text-anchor="start">${text}</text>`;
  }

  // o: w, h, uid, label, points, min (%), threshold (°C), needsFull, source,
  // now {t, d, target}.
  function chart(o) {
    const { w, h, points } = o;
    const L = 66;
    const R = 22;
    const T = 38;
    const B = 58;
    const X = t => L + t * (w - L - R) / 100;
    const Yp = p => (h - B) - p * (h - B - T) / 100;
    const Y = d => Yp(d * 100 / 255);
    const id = o.uid;
    const size = 12;
    // Boxes that the label of the operating point must not cover: the text
    // of the minimum and the operating point.
    const obstacles = [];
    const hits = (x, y, bw, bh) => obstacles.some(r =>
      x < r.x + r.w + 4 && x + bw + 4 > r.x && y < r.y + r.h + 4 && y + bh + 4 > r.y);

    let s = `<svg class="wk" width="${w}" height="${h}" viewBox="0 0 ${w} ${h}" role="img" aria-label="${o.label || ""}">`;
    s += `<defs>
      <linearGradient id="g-${id}" x1="0" y1="0" x2="0" y2="1">
        <stop offset="0" style="stop-color:var(--accent-bg);stop-opacity:.30"/>
        <stop offset="1" style="stop-color:var(--accent-bg);stop-opacity:.04"/>
      </linearGradient>
      <pattern id="h-${id}" width="6" height="6" patternUnits="userSpaceOnUse" patternTransform="rotate(45)">
        <line x1="0" y1="0" x2="0" y2="6" style="stroke:currentColor;stroke-opacity:.2;stroke-width:2"/>
      </pattern>
    </defs>`;

    // grid and axes
    for (let t = 0; t <= 100; t += 10) {
      s += `<line class="grid" x1="${X(t)}" y1="${T}" x2="${X(t)}" y2="${h - B}"/>`;
    }
    for (const p of [0, 25, 50, 75, 100]) {
      s += `<line class="${p === 0 ? "axis" : "grid"}" x1="${L}" y1="${Yp(p)}" x2="${w - R}" y2="${Yp(p)}"/>`;
      s += `<text class="tick" x="${L - 7}" y="${Yp(p) + 4}" text-anchor="end">${p}${NB}%</text>`;
    }
    s += `<line class="axis" x1="${L}" y1="${T}" x2="${L}" y2="${h - B}"/>`;
    for (let t = 0; t <= 100; t += 20) {
      s += `<text class="tick" x="${X(t)}" y="${Yp(0) + 20}" text-anchor="middle">${t}${NB}°C</text>`;
    }
    s += `<text class="atitle" x="${L + (w - L - R) / 2}" y="${h - 10}" text-anchor="middle">Temperatura: ${o.source}</text>`;
    s += `<text class="atitle" transform="translate(16 ${T + (h - B - T) / 2}) rotate(-90)" text-anchor="middle">Wypełnienie</text>`;

    // emergency band and the zone below the minimum
    s += `<rect x="${X(o.threshold)}" y="${T}" width="${X(100) - X(o.threshold)}" height="${h - B - T}" style="fill:var(--error-bg);fill-opacity:.1"/>`;
    s += `<rect x="${L}" y="${Yp(o.min)}" width="${w - R - L}" height="${Yp(0) - Yp(o.min)}" style="fill:url(#h-${id})"/>`;
    s += `<line x1="${L}" y1="${Yp(o.min)}" x2="${w - R}" y2="${Yp(o.min)}" style="stroke:currentColor;stroke-opacity:.4;stroke-dasharray:3 3"/>`;

    // area below the curve
    const first = points[0];
    const last = points[points.length - 1];
    const solid = points.map(([t, d]) => `${X(t)},${Y(d)}`).join(" ");
    s += `<polygon points="${X(0)},${Yp(0)} ${X(0)},${Y(first[1])} ${solid} ${X(100)},${Y(last[1])} ${X(100)},${Yp(0)}" style="fill:url(#g-${id})"/>`;

    // Texts of the zones. The minimum sits at the bottom left, below the
    // curve line, so that it never hides the curve; the threshold sits above
    // the plot, at the top of its line, ending at the line.
    const minimum = `Poniżej minimum ${o.min}${NB}%`;
    s += label(L + 8, Yp(0) - 9, minimum, size, "zone");
    obstacles.push({ x: L + 4, y: Yp(0) - 9 - size, w: textWidth(minimum, size) + 8, h: size + 6 });
    const limit = X(o.threshold);
    s += `<line x1="${limit}" y1="${T - 10}" x2="${limit}" y2="${h - B}" style="stroke:var(--error);stroke-width:1.5;stroke-dasharray:5 3"/>`;
    const threshold = o.needsFull
      ? `Próg awaryjny ${o.threshold}${NB}°C: od niego 100${NB}%`
      : `Próg awaryjny ${o.threshold}${NB}°C`;
    s += `<text x="${limit + 4}" y="${T - 16}" text-anchor="end" style="fill:var(--error);font-weight:700">${threshold}</text>`;

    // curve
    if (first[0] > 0) s += `<line x1="${X(0)}" y1="${Y(first[1])}" x2="${X(first[0])}" y2="${Y(first[1])}" class="curve dashed"/>`;
    if (last[0] < 100) s += `<line x1="${X(last[0])}" y1="${Y(last[1])}" x2="${X(100)}" y2="${Y(last[1])}" class="curve dashed"/>`;
    s += `<polyline points="${solid}" class="curve"/>`;
    if (o.needsFull) {
      s += `<circle cx="${limit}" cy="${Yp(100)}" r="5" style="fill:var(--surface);stroke:var(--error);stroke-width:2"/>`;
    }

    // operating point: guides, axis markers and the dot (drawn after the
    // points of the curve)
    const cx = X(o.now.t);
    const cy = Y(o.now.d);
    s += `<line x1="${cx}" y1="${Yp(0)}" x2="${cx}" y2="${cy}" class="guide"/>`;
    s += `<line x1="${L}" y1="${cy}" x2="${cx}" y2="${cy}" class="guide"/>`;
    s += `<path d="M${L - 1},${cy - 5} L${L + 6},${cy} L${L - 1},${cy + 5} Z" style="fill:var(--live)"/>`;
    s += `<path d="M${cx - 5},${Yp(0) + 1} L${cx},${Yp(0) - 6} L${cx + 5},${Yp(0) + 1} Z" style="fill:var(--live)"/>`;
    // where the duty cycle is heading while the output ramps
    const target = o.now.target;
    if (target != null && Math.abs(Y(target) - cy) > 3) {
      const ty = Y(target);
      s += `<line x1="${cx}" y1="${cy}" x2="${cx}" y2="${ty}" style="stroke:var(--accent-bg);stroke-width:2;stroke-dasharray:3 3"/>`;
      s += `<circle cx="${cx}" cy="${ty}" r="6" style="fill:var(--surface);stroke:var(--accent-bg);stroke-width:2.5"/>`;
    }
    const r = 6.5;
    const dot = `<circle cx="${cx}" cy="${cy}" r="${r * 2}" style="fill:var(--live);fill-opacity:.2"/>` +
      `<circle cx="${cx}" cy="${cy}" r="${r}" style="fill:var(--live);stroke:var(--surface);stroke-width:2.5"/>`;

    // Places the label of the operating point where it covers neither the
    // text of the minimum nor the point itself.
    function nowLabel() {
      const lines = [`Teraz ${f1(o.now.t)}${NB}°C · ${pct(o.now.d)}${NB}%`];
      if (target != null) lines.push(`cel ${pct(target)}${NB}%`);
      const cw = Math.max(...lines.map((l, i) => textWidth(l, 12, i === 0 ? 700 : 400))) + 30;
      const ch = 12 + lines.length * 17;
      const inside = (x, y) => x >= L + 4 && x + cw <= w - R && y >= T && y + ch <= h - B - 4;
      const candidates = [];
      for (const dy of [16, 40, 70, -16 - ch, -40 - ch, -70 - ch]) {
        for (const dx of [18, -18 - cw, 40, -40 - cw]) candidates.push([cx + dx, cy + dy]);
      }
      // No free spot (a narrow chart): no label.
      const spot = candidates.find(([x, y]) => inside(x, y) && !hits(x, y, cw, ch));
      if (!spot) return "";
      const [bx, by] = spot;
      let s2 =`<rect x="${bx}" y="${by}" width="${cw}" height="${ch}" rx="8" class="chip"/>`;
      s2 += `<circle cx="${bx + 13}" cy="${by + 17}" r="4" style="fill:var(--live)"/>`;
      lines.forEach((l, i) => {
        s2 += `<text x="${bx + 23}" y="${by + 21 + i * 17}"${i ? ' class="tick"' : ' style="font-weight:700"'}>${l}</text>`;
      });
      return s2;
    }
    obstacles.push({ x: cx - 14, y: cy - 14, w: 28, h: 28 });
    if (target != null) obstacles.push({ x: cx - 10, y: Y(target) - 10, w: 20, h: 20 });

    for (const [i] of groups(points)) {
      s += `<circle cx="${X(points[i][0])}" cy="${Y(points[i][1])}" r="4.5" style="fill:var(--accent-bg);stroke:var(--surface);stroke-width:2"/>`;
    }
    s += dot;
    s += nowLabel();
    s += `</svg>`;
    return s;
  }

  window.fanChart = { NB, pct, dutyAt, chart };
})();
