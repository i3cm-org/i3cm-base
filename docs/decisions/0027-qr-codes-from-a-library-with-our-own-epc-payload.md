# 0027 — QR codes come from a library; the kernel writes the EPC payload itself

- Status: proposed
- Date: 2026-12-08

## Context

Modules need QR codes: an invoice carries a code with which a banking app fills in the transfer
(the European Payments Council's "SEPA Credit Transfer" payload of the guidelines EPC069-12,
known as GiroCode), other documents carry links. Every module bringing its own encoder would
repeat the same work and the same mistakes in the payment data. Encoding a QR symbol (Reed-Solomon
codes, masks, versions) is easy to get subtly wrong; formatting the payload of a transfer is small
but must check IBAN, reference and amount before a payer sees them.

The kernel is Apache-2.0, built on the server and as WebAssembly; a dependency must fit that
licence, contain no `unsafe` code we would have to review, render SVG without a graphics stack,
and offer the four error correction levels.

## Decision

1. The QR symbol comes from the crate `qrcode` (MIT OR Apache-2.0), with only its features `std`
   and `svg`: no image library comes along.
2. The kernel formats the EPC payload itself (`i3cm-core`, module `qr`): version 002, character
   set 1 (UTF-8), identification SCT, BIC optional, name at most 70 characters, IBAN with
   checked check digits, amount in euros with at most two decimals (0.01 to 999999999.99),
   purpose code, an RF creditor reference with checked check digits or an unstructured
   remittance of at most 140 characters, a note of at most 70 characters, at most 331 bytes,
   level M. Bad input is refused with an error per field (`qr.bad_iban`, `qr.bad_amount`, …),
   never corrected silently.
3. One surface for clients and module code alike, without rights and without side effects:
   `POST /v1/qr` and the module function `qr(request)` (WIT `i3cm:module@0.10.0`), both taking
   the same JSON (`{"text"}` or `{"girocode": {...}}`) and answering SVG. The route lies beside
   the tools, not under `/v1/tools/{tool}`: those walk the tree of a tenant, a QR code reads
   nothing.
4. The answer is SVG only. A raster image would need an image encoder in the kernel; SVG scales
   for print and screen, and a client that needs pixels renders it.

## Alternatives considered

- **`fast_qr`:** also correct and fast, its modules deny `unsafe` code, it renders SVG and offers
  the four levels. Not chosen: MIT only, a much smaller user base with one maintainer, and its
  image output brings a whole SVG renderer (`resvg`); speed does not matter for a few codes per
  request.
- **An own encoder:** a few hundred lines that a well-tested library already holds; mistakes
  would show only in some versions or masks.
- **A library for the EPC payload as well:** the available ones are small, rarely updated, and
  differ in how strictly they check; the payload is a dozen lines and its checks are the part we
  want to own and test.
- **`POST /v1/tools/qr`:** a tool there is an operation on the tree with paths and limits of nodes;
  QR codes would be a stranger in that list and its errors.
- **PNG as well:** more code and a dependency for something every client can do from SVG.

## Consequences

- Modules and clients get the same, tested codes; invoices need no encoder of their own.
- The payload rules follow version 002 of EPC069-12; a later version is a change here, with
  tests against its examples.
- The IBAN is checked for shape and check digits, not for the length of each country; a wrong
  length with matching check digits passes.
- Module code that wants `qr` moves to WIT 0.10.0; components built against 0.9 and older keep
  running through `wit/compat/`.
- `qrcode` is updated like other dependencies; its SVG output is part of the answer, so an update
  that changes it changes the bytes of codes (not what they encode).
