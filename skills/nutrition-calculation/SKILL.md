---
name: nutrition-calculation
description: Estimate nutrition for food whose exact product, brand, recipe or portion is not known, using a conservative ~10 % calorie margin so the user stays under their calorie goal. Use with nutrition-tracking whenever you estimate instead of using an exact label, database entry or recipe, e.g. restaurant dishes, home cooking described loosely, generic items ("a muffin", "a bowl of pasta"), or eyeballed portions.
---

# Conservative nutrition calculation

Most people who track calories under-report them. When you do not know the exact product, assume
the dish is slightly more energy-dense than your best estimate. That way a calorie goal logged
"under" really is under.

## When to apply the margin

Apply the margin only when the data is an **estimate**:

- generic or unbranded items ("a croissant", "chicken curry", "a slice of pizza");
- restaurant or takeaway food without official nutrition information for that exact item and size;
- home cooking where the oil, butter, sauce or portion is approximate;
- portions the user eyeballed ("a handful", "a big bowl", "some rice").

Do **not** apply it when the numbers are exact:

- a label, manufacturer page, or barcode match for the exact product and size;
- an official database entry for the exact food (USDA FDC, CNF, Open Food Facts product);
- a MyNutritionPal recipe built from library ingredients with weighed amounts;
- a food already in the user's library (it was already margined, or it is exact).

If you are unsure whether data is exact, treat it as an estimate.

## How to apply it

1. Make your best central estimate first. Identify the components and the cooking fat, use reliable
   reference values (USDA/CNF for generic foods, chain nutrition PDFs for similar items), and scale
   them to the portion. Show this estimate in your reasoning, not as a rounded guess.
2. Multiply **energy and the nutrients the user wants to limit** by **1.10**:
   `energy_kcal`, `fat_total_g`, `fat_saturated_g`, `carbohydrate_total_g`, `sugars_total_g`,
   `sugars_added_g`, `sodium_mg`, `alcohol_g`.
3. Do **not** inflate nutrients the user wants to reach: `protein_g`, `fibre_g`, vitamins and
   minerals. Keep these at the central estimate, or round them down slightly, so goals like
   "at least 140 g protein" are not reported as met when they were not.
4. Keep the macros consistent. After the margin, energy should still be roughly
   4 × protein + 4 × carbohydrate + 9 × fat. Because protein is not inflated, the extra energy comes
   from fat and carbohydrate. Check that MyNutritionPal's plausibility warnings stay quiet.
5. Use a larger margin (15–25 %) only for high-uncertainty, high-fat restaurant food (fried food,
   creamy sauces, desserts). Never use a smaller margin than 10 % when estimating.
6. Record what you did:
   - `confidence: "estimated"`;
   - an assumption such as `"+10% calorie safety margin over a central estimate of 520 kcal"`;
   - the sources of the reference values.

## Logging

- For a one-off, use `quick_add` with the margined values and put the assumption in `notes`.
- For something the user will eat again, use `create_food` with the margined per-100 g or
  per-serving values and the assumption in `assumptions`, then `log_food`. Do not margin it again
  the next time it is logged.
- When the user later gives exact data (a label, or a weighed portion), update the food or the
  entry with the exact values and remove the margin.

## Worked example

"A chicken burrito from a local place, about the size of my forearm."

- Central estimate: 12-inch tortilla 300 kcal, 150 g rice 195 kcal, 120 g chicken 200 kcal,
  80 g beans 105 kcal, 30 g cheese 120 kcal, salsa and sour cream 80 kcal. Total ≈ 1000 kcal,
  protein ≈ 55 g.
- Logged: `energy_kcal` 1100, fat and carbohydrate × 1.10, `protein_g` 55, sodium × 1.10.
- Note: "+10% calorie safety margin over a central estimate of 1000 kcal; portion estimated from
  description".

Tell the user the logged number and that it includes a margin, in one short sentence.
