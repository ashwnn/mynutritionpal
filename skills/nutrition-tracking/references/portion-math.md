# Portion maths and preparation effects

All numbers are typical values for estimation. Prefer measured weights and specific sources.

## Scaling

`nutrient for portion = nutrient per basis × (portion amount ÷ basis amount)`

Example: 389 kcal per 100 g, eaten 27 g → 389 × 27 / 100 = 105.03 kcal. MyNutritionPal does this for
you when you log `27 g` of a food stored per 100 g.

## Units MyNutritionPal converts

| Unit | Value |
| --- | --- |
| oz | 28.3495 g |
| lb | 453.592 g |
| tsp | 4.92892 ml |
| tbsp | 14.7868 ml |
| cup (US) | 236.588 ml |
| cup_metric | 250 ml |
| fl_oz (US) | 29.5735 ml |

Volume ↔ mass needs a density (`density_g_per_ml`) or a serving with both `mass_g` and `volume_ml`.
Typical densities: water/milk ≈ 1.03, oil ≈ 0.92, honey ≈ 1.42, flour ≈ 0.53 (spooned), granulated
sugar ≈ 0.85, cooked rice ≈ 0.8 (loosely packed).

## Raw vs cooked yields (cooked weight ÷ raw weight)

| Food | Yield |
| --- | --- |
| Chicken breast, roasted/grilled | 0.70–0.75 |
| Ground beef, pan-fried, drained | 0.70 |
| Salmon, baked | 0.80 |
| White rice, boiled | 2.5–3.0 |
| Brown rice, boiled | 2.3–2.6 |
| Pasta, boiled | 2.2–2.5 |
| Dried lentils, boiled | 2.4–2.8 |
| Oats, porridge with water | 3.5–6 (depends on water) |
| Vegetables, sautéed | 0.6–0.9 |

If the user weighed cooked food but you have raw data, convert: `raw g = cooked g ÷ yield`. Or use
a database entry for the cooked form. Say which you did.

## Cooking fat

| Method | Share of oil that ends up in the food |
| --- | --- |
| Pan-fry / sauté, oil left in pan | 40–70 % |
| Stir-fry, everything eaten | 90–100 % |
| Deep-fried (battered) | 8–25 g oil per 100 g food |
| Roasted vegetables tossed in oil | ~100 % |

1 tbsp oil ≈ 13.6 g ≈ 120 kcal. In recipes, add oil as an ingredient with `fraction` set to the
absorbed share (e.g. `0.6`).

## Worked example: homemade chicken and rice bowl

User: "150 g cooked chicken breast, a cup of cooked white rice, cooked in a tablespoon of olive oil,
with 2 tbsp teriyaki sauce."

1. Chicken: use a cooked (roasted) chicken breast food; log `150 g`.
2. Rice: 1 cup cooked white rice ≈ 158 g (USDA). Log `158 g` of cooked rice or `1 cup` if the food
   has a cup serving.
3. Oil: 1 tbsp (13.6 g); pan-fried, assume 60 % absorbed → log ~8.2 g olive oil, or build a recipe
   with `fraction: 0.6`. State the assumption.
4. Sauce: find the brand's label; 2 tbsp ≈ 36 g.
5. Log each component (or save as a recipe / saved meal if it recurs), then call
   `daily_summary`.
