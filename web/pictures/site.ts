// What Riley's agent builds in the picture of a preview: the dashboard of a greenhouse, with a chart. It stands in for a
// development server, and only draws numbers that are made up.

const HOURS = 24
const at = (hour: number) => 21 + 5 * Math.sin(((hour - 9) / HOURS) * 2 * Math.PI) + 0.7 * Math.sin(hour * 1.7)
const x = (hour: number) => 40 + hour * 23
const y = (celsius: number) => 220 - (celsius - 12) * 13
const points = Array.from({ length: HOURS + 1 }, (_, hour) => `${x(hour)},${y(at(hour)).toFixed(1)}`)
const lines = [15, 20, 25].map(
  (celsius) => `<path d="M40 ${y(celsius)}H592" stroke="#dfe7dc"/><text x="30" y="${y(celsius) + 4}" text-anchor="end">${celsius}°</text>`,
)
const hours = [0, 6, 12, 18, 24].map((hour) => `<text x="${x(hour)}" y="244" text-anchor="middle">${String(hour % 24).padStart(2, "0")}:00</text>`)
const card = (name: string, value: string) => `<div class="card"><span>${name}</span><strong>${value}</strong></div>`

export const site = `<!doctype html><html lang="en"><meta charset="utf-8"><title>Greenhouse</title>
<meta name="viewport" content="width=device-width">
<style>
  body { margin: 0; background: #f4f8f1; color: #1d2b1a; font: 16px system-ui, sans-serif; }
  header { background: #2f6b3a; color: #fff; padding: 16px 24px; font-weight: 600; font-size: 18px; }
  main { padding: 24px; display: grid; gap: 20px; }
  .cards { display: grid; grid-template-columns: repeat(3, 1fr); gap: 16px; }
  .card, figure { background: #fff; border: 1px solid #dfe7dc; border-radius: 10px; padding: 16px; margin: 0; }
  .card span { display: block; color: #5d6f58; font-size: 14px; }
  .card strong { font-size: 26px; }
  figcaption { font-weight: 600; margin-bottom: 8px; }
  svg { width: 100%; } text { font-size: 12px; fill: #5d6f58; }
</style>
<header>Greenhouse</header>
<main>
  <div class="cards">${card("Temperature", "23.4 °C")}${card("Humidity", "61 %")}${card("Soil", "Moist")}</div>
  <figure><figcaption>The last 24 hours</figcaption>
    <svg viewBox="0 0 610 256">${lines.join("")}${hours.join("")}
      <path d="M${x(0)},220L${points.join("L")}L${x(HOURS)},220Z" fill="#2f6b3a" opacity=".12"/>
      <polyline points="${points.join(" ")}" fill="none" stroke="#2f6b3a" stroke-width="3" stroke-linejoin="round"/>
    </svg>
  </figure>
</main></html>`
