# MyNutritionPal data shapes

## Food (`create_food`)

```json
{
  "food": {
    "name": "Greek yogurt, plain, 2%",
    "brand": "Example Dairy",
    "kind": "branded",
    "barcode": "0012345678905",
    "basis_amount": 100,
    "basis_unit": "g",
    "density_g_per_ml": 1.05,
    "servings": [{ "label": "3/4 cup", "mass_g": 175, "volume_ml": 175, "is_default": true }],
    "nutrients": {
      "energy_kcal": 73,
      "protein_g": 9.7,
      "fat_total_g": 2,
      "carbohydrate_total_g": 3.9,
      "sugars_total_g": 3.9,
      "calcium_mg": { "dv_percent": 9, "dv_reference": "ca-hc-2016", "note": "label lists %DV only" }
    },
    "confidence": "verified",
    "assumptions": null,
    "notes": "Label photographed 2026-01-10",
    "sources": [
      { "kind": "label", "citation": "Package label", "url": null },
      { "kind": "manufacturer", "url": "https://example.com/products/yogurt", "retrieved_at": "2026-01-10" }
    ]
  },
  "allow_duplicate": false
}
```

- `kind`: `generic`, `branded`, `restaurant`, `homemade`, `recipe`, `other`.
- `basis_unit`: `g`, `ml` or `serving` (then `basis_amount` is usually 1 and servings describe it).
- Source `kind`: `label`, `manufacturer`, `restaurant`, `database`, `provider`, `recipe`,
  `user`, `calculation`, `estimate`, `other`.
- The response includes `warnings` (plausibility checks, possible duplicates) to act on.

## Diary entry (`log_food`)

```json
{ "food_id": "…", "quantity": 1.5, "unit": "serving", "date": "2026-01-10", "meal": "breakfast",
  "consumed_at": "08:15", "notes": "with berries" }
```

`unit` may also be a serving label (`"slice"`), and `serving_id` picks a specific serving.

## Quick add (`quick_add`)

```json
{ "name": "Office birthday cake slice", "meal": "snack", "confidence": "estimated",
  "nutrients": { "energy_kcal": 350, "fat_total_g": 16, "carbohydrate_total_g": 48, "protein_g": 4 },
  "notes": "Estimated from a typical slice of frosted sponge cake, ~100 g" }
```

Quick-add nutrients describe the whole portion.

## Recipe (`create_recipe`)

```json
{ "name": "Chicken and rice bowl", "servings": 2, "cooked_weight_g": 820,
  "ingredients": [
    { "food_id": "<chicken>", "quantity": 400, "unit": "g", "note": "raw weight" },
    { "food_id": "<rice, dry>", "quantity": 150, "unit": "g" },
    { "food_id": "<olive oil>", "quantity": 1, "unit": "tbsp", "fraction": 0.6, "note": "60% absorbed" }
  ],
  "assumptions": "Oil absorption estimated" }
```

## Goals (`set_goals`)

```json
{ "effective_from": "2026-01-01",
  "targets": { "energy_kcal": { "target": 2200 }, "protein_g": { "min": 140 },
               "sodium_mg": { "max": 2300 }, "fibre_g": null },
  "target_weight_kg": 75 }
```

Targets inherit from the previous goal by default; `null` removes one.
