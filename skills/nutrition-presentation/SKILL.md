---
name: nutrition-presentation
description: Present MyNutritionPal meal logs, calories, macros, goal progress and intake trends as visual cards and charts, with a Markdown fallback. Use when showing a logged meal, daily totals or a nutrition review.
---

# Present nutrition visually

Use the client's native visual surface when available (for example, Claude Visualize, ChatGPT
Intelligent UI or Gemini A2UI). Use only capabilities the client actually exposes. The MCP server
supplies the data, not a renderer. If the client can't render visuals or the user requests plain
text, use a concise Markdown table with the same values and caveats.

When the client supports custom styling, use MyNutritionPal blue (`#0C69E6`) and emerald green
(`#10B47B`) as accents for cards and charts.

- **Meal card:** Show the meal and portion, calories (kcal), protein, carbohydrates and fat (g).
  For multiple foods, add a compact per-food breakdown and a meal total.
- **Daily dashboard:** Lead with calories and macro totals. For each configured target, show
  consumed, target and remaining or over by, with a labelled progress bar. If there is no target,
  show the total without a bar. Do not imply that reaching an upper limit is a goal.
- **Trends:** For several dates, use a labelled chart with units and a visible date range. Show
  gaps for unlogged days, not zeros. For a single day, use the daily dashboard instead.

Use totals and goals returned by MyNutritionPal. Distinguish missing nutrients from recorded zeros,
label estimates and partial coverage, and do not invent precision. Keep exact values visible next
to bars or charts; don't rely on color alone. A visual is a readout, not permission to log, modify
or delete anything.
