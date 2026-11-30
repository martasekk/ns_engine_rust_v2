# Datastore contract, version 1

What a company's public datastore holds, and the rules every document passes before it is written or believed.
The chatbot reads these documents, the importer writes them, and any later reader (for example `graph_engine`)
shares nothing with either except this page. The rules are enforced in `crates/datastore/src/contract.rs`; a
document that breaks one does not parse.

The contract names no shop platform and no search engine. It changes only by adding optional fields, which a
version-1 reader ignores. A change that would break a reader gets a new version and new index names.

Each company has two collections, named with its prefix: `<prefix>_products` and `<prefix>_info`.
Lengths are counted in characters, not bytes.

## Product

| Field | Type | Rule |
|---|---|---|
| `v` | integer | `1` |
| `id` | string | 1 to 511 bytes of `A-Z a-z 0-9 _ -`; the shop's product id |
| `reference` | string or null | the shop's own product code; one line, at most 64 |
| `name` | string | one non-empty line, at most 200 |
| `description` | string | plain text, may be empty, line breaks allowed, at most 4,000 |
| `price_minor` | integer | current price with VAT in minor units (haléře, cents); at most 10^15 |
| `price_original_minor` | integer or null | the struck-through price; when present, above `price_minor` |
| `currency` | string | three capital letters (ISO 4217) |
| `availability` | string | `in_stock`, `on_order`, `sold_out` or `unknown` |
| `quantity` | integer or null | pieces left; null when the source gives no number |
| `gone_at` | integer or null | Unix seconds when it became `sold_out` |
| `condition` | string or null | the shop's own grade name; one line, at most 100 |
| `warranty_months` | integer or null | at most 240 |
| `category` | array of strings | the path, outermost first; at most 8 levels, each one line of at most 100 |
| `manufacturer` | string or null | the brand; one line, at most 100 |
| `features` | object, string to string | parameters as the shop names them; at most 80; names at most 100, values at most 200 |
| `features_text` | string | `features` as one line, `name: value; name: value`, in sorted name order |
| `url` | string | `http://` or `https://`, no spaces, at most 2,000 bytes |
| `updated_at` | integer | Unix seconds of the write |
| `stock_checked_at` | integer | Unix seconds when the quantity was last read from the shop |

Rules across fields:

- `gone_at` is set exactly when `availability` is `sold_out`.
- A `sold_out` product has no quantity above zero. An `in_stock` product has no quantity of zero.
- `features_text` is never taken from the input. It is rebuilt from `features` on every read and write, so the
  text that is searched cannot disagree with the parameters that are shown.

A `sold_out` product is one that is no longer on offer: sold, switched off or deleted in the shop. It stays in the
collection for a number of days the company sets, so that a question about it can be answered with what happened.

## Info document

| Field | Type | Rule |
|---|---|---|
| `v` | integer | `1` |
| `id` | string | as a product id |
| `kind` | string | `faq`, `policy`, `page` or `person` |
| `title` | string | one non-empty line, at most 200 |
| `text` | string | non-empty, line breaks allowed, at most 8,000 |
| `url` | string or null | as a product url |
| `updated_at` | integer | Unix seconds of the write |

## Index settings

Set by the importer's `init`, and on every new `<prefix>_products_next` and `<prefix>_info_next` before it is
swapped in (a swap carries the settings with the documents). Both indexes have the primary key `id`.

| Index | Searchable, in order of importance | Filterable | Sortable |
|---|---|---|---|
| `<prefix>_products` | `name`, `reference`, `manufacturer`, `category`, `features_text`, `description` | `price_minor`, `availability`, `category`, `manufacturer`, `condition`, `gone_at`, `id` | `price_minor` |
| `<prefix>_info` | `title`, `text` | `kind` | none |

Typo tolerance stays at the service's defaults. A reader may filter and sort only on the fields above.

## Keys

- **Search key**, for the chatbot: the action `search` on `<prefix>_products` and `<prefix>_info` only. It reads
  neither the importer's own `<prefix>_sync` nor `<prefix>_products_next`, and it cannot write.
- **Import key**, for the importer: document, index, settings, swap and task actions on the company's own indexes
  only. `init` names them exactly (`<prefix>_products`, `<prefix>_products_next`, `<prefix>_info`,
  `<prefix>_info_next`, `<prefix>_sync`) rather than as the pattern `<prefix>_*`, which would also match the
  indexes of a company whose prefix is this one followed by `_` and more.
- Both are made by `init` with the master key, which `init` reads from `NS_MEILI_MASTER_KEY` in the environment of
  that one run and which is never stored. `init` writes the two values into the gitignored `.env` beside the
  configuration under the variable names the `[datastore]` section gives (`key_env`, default `NS_DATASTORE_KEY`;
  `import_key_env`, default `NS_DATASTORE_IMPORT_KEY`), refuses to replace a variable that is already set, and
  prints only the names.
- The shop key is the shop's own and GET-only; the contract does not depend on it.

## Example

```json
{"v":1,"id":"188229","reference":"A1-8366","name":"Bezdrátová sluchátka Example 1061T, černá",
 "description":"Bezdrátový headset pro hovory.\nS potlačením hluku.","price_minor":440400,
 "price_original_minor":749000,"currency":"CZK","availability":"in_stock","quantity":1,"gone_at":null,
 "condition":"Rozbalené","warranty_months":24,"category":["TV, PC a audio","Sluchátka"],
 "manufacturer":"Example","features":{"S Bluetooth":"ano","Typ sluchátek":"okolo uší"},
 "features_text":"S Bluetooth: ano; Typ sluchátek: okolo uší",
 "url":"https://shop.example/sluchatka/188229-bezdratova-sluchatka.html",
 "updated_at":1795000000,"stock_checked_at":1795000060}
```

The same document, on one line, is the golden value in the crate's tests.
