# REST API examples

The examples below use `curl` and assume these variables:

```sh
B=https://nutrition.example.com/api/v1
T=nlp_your_token
```

## Create a food

`nutrients` are per 100 g unless you set `basis_amount` and `basis_unit` (`g`, `ml` or `serving`). Nutrient keys accept
common aliases such as `calories`, `protein`, `fat`, `carbs` and `sodium`. A plain number is taken to be in the
nutrient's canonical unit. Use an object to give another unit, a %DV, or a confidence level.

Leave out nutrients you do not know. A `0` means the food is known to contain none.

```sh
curl -s $B/foods -H "Authorization: Bearer $T" -H 'Content-Type: application/json' -d '{
  "name": "Rolled oats", "brand": "Quaker", "barcode": "0055577105108",
  "nutrients": { "calories": 379, "protein": 13.2, "fat": 6.5, "carbs": 67.7, "fibre_g": 10.1,
                 "iron_mg": { "dv_percent": 25 } },
  "servings": [{ "label": "cup", "mass_g": 81, "is_default": true }],
  "confidence": "verified",
  "sources": [{ "kind": "label", "title": "Package label" }]
}'
```

## Log food

The `unit` can be a mass or volume unit (`g`, `oz`, `ml`, `cup`, `tbsp`) when the food allows the conversion, `serving`,
or one of the food's own serving labels. When you leave out `date`, it is today in `MYNUTRITIONPAL_TIMEZONE`. When you
leave out `meal`, it is chosen from the time of day.

```sh
curl -s $B/diary -H "Authorization: Bearer $T" -H 'Content-Type: application/json' \
  -H 'Idempotency-Key: 4f1c…' \
  -d '{ "food_id": "…", "quantity": 0.5, "unit": "cup", "meal": "breakfast" }'

curl -s $B/diary/quick-add -H "Authorization: Bearer $T" -H 'Content-Type: application/json' \
  -d '{ "name": "Restaurant burrito (estimate)", "nutrients": { "calories": 950, "protein": 40 }, "meal": "lunch" }'
```

## Recipes

When `cooked_weight_g` is set, you can log a recipe by cooked weight. Use `fraction` for ingredients that are only partly
eaten, such as frying oil.

```sh
curl -s $B/recipes -H "Authorization: Bearer $T" -H 'Content-Type: application/json' -d '{
  "name": "Rice pilaf", "servings": 4, "cooked_weight_g": 900,
  "ingredients": [
    { "food_id": "<rice>", "quantity": 300, "unit": "g" },
    { "food_id": "<olive oil>", "quantity": 2, "unit": "tbsp", "fraction": 0.8 }
  ]
}'
```

## Goals and reports

```sh
curl -s $B/goals -H "Authorization: Bearer $T" -H 'Content-Type: application/json' -d '{
  "effective_from": "2026-01-01",
  "targets": { "energy_kcal": { "target": 2200 }, "protein_g": { "min": 140 }, "sodium_mg": { "max": 2300 } },
  "target_weight_kg": 75
}'

curl -s "$B/progress/today" -H "Authorization: Bearer $T"
curl -s "$B/history/30d" -H "Authorization: Bearer $T"     # 24h, 7d, 30d, 90d or all
curl -s "$B/summary/day?date=today" -H "Authorization: Bearer $T"
curl -s "$B/summary/week" -H "Authorization: Bearer $T"
curl -s "$B/summary?from=2026-01-01&to=2026-01-31" -H "Authorization: Bearer $T"
curl -s "$B/trends/protein_g?from=2026-01-01" -H "Authorization: Bearer $T"
curl -s "$B/analytics/top-sources?nutrient=sodium_mg" -H "Authorization: Bearer $T"
```

## Body metrics

```sh
curl -s $B/body-metrics -H "Authorization: Bearer $T" -H 'Content-Type: application/json' \
  -d '{ "weight": 180, "weight_unit": "lb", "body_fat_pct": 18.5 }'
```

## Destructive operations

```sh
curl -s -X DELETE $B/diary/days/2026-01-05 -H "Authorization: Bearer $T"
# 409 {"error":"confirmation_required","preview":{…},"confirmation_token":"…"}
curl -s -X DELETE $B/diary/days/2026-01-05 -H "Authorization: Bearer $T" -H 'X-Confirmation-Token: …'
```

## Export and import

```sh
curl -s $B/export -H "Authorization: Bearer $T" > export.json
curl -s $B/export/diary -H "Authorization: Bearer $T" > diary.csv
curl -s $B/import -H "Authorization: Bearer $T" -H 'Content-Type: application/json' --data-binary @export.json
# Check the preview, then repeat the call with -H 'X-Confirmation-Token: …'
```
