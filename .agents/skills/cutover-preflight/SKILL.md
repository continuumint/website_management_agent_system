---
name: cutover-preflight
description: "Report which required languages have no content before a site cutover, using wms locales preflight. Read-only."
---

# cutover-preflight

Lists the required languages that still lack content. It changes nothing. The cutover decision belongs to a person.

## Before you start

The site has a translation policy. Its required languages are the checklist.

## Command

```sh
wms locales preflight --site <site>
```

## Rules

- Coverage is checked for each document in each required language. If no document has a language, it is reported once for the whole site, with `documentUuid: "*"`.
- Only recorded versions count. Drafts do not.
- **Full coverage does not mean ready to launch.** This does not check whether a translation is approved, current or displayed correctly.

## Result

`policyUuid`, `requiredLocales`, `coveredDocuments`, `gaps`, `ready`. Exit code 0 when everything is covered, 1 when something is missing.
