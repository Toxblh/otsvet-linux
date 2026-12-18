# The protocol as JSON Schema

`PROTOCOL.md` says what the messages mean; `schema/` says exactly what they look like, one JSON Schema (draft
2020-12) per message. Both ends check what they send against it, and read every example here.

| Path | What |
|---|---|
| `schema/<message>.json` | `hello`, `welcome`, `error`, `calls`, `call_cmd`, `call_voice`, `calls_setup`, `calls_bt`, `contacts`; `common.json` holds the shared pieces |
| `examples/<message>/` | messages that must validate: what each end sends today |
| `invalid/<message>/` | messages that must not validate, so that every validator is seen to refuse them for the same reasons |
| `check.py` | the full check with Python's `jsonschema`; `check.py <message> FILE...` checks messages an implementation wrote |

## Rules

- **Each end sends what validates.** Objects whose fields are all known say `additionalProperties: false`: a new
  field goes into the schema and `PROTOCOL.md` with the code.
- **Readers are lenient field by field.** A field of the wrong type reads as absent; an unknown field is ignored.
- **Optional unless required.** A missing flag is "unknown", not `false`.
- **Keywords**: only those `check.py` lists in `KEYWORDS`.

Run: `uv run --with jsonschema protocol/check.py`.
