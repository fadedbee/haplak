# Haplak

**H**ighly **A**vailable, **P**ragmatic **L**ive **A**pp **K**it.

Haplak is a Rust framework for fault-tolerant web applications: live pages, a replicated
database and consensus, in one binary that runs on a cluster of machines and keeps serving
while a minority of them are down.

An app depends on this crate alone. It re-exports the framework's parts (`haplak::view`,
`haplak::db`, `haplak::consensus`, and with their features `haplak::auth`, `haplak::mail`,
`haplak::export` and `haplak::tls`), the macros (`#[haplak::model]`,
`#[derive(haplak::Template)]`, `haplak::msg!` and the rest), and a prelude.

Early and unstable: until version 1.0.0, any release may change the API and the formats of
data on disk, and data directories from an earlier release are refused, not migrated.

Licensed under either of MIT or Apache-2.0, at your option.
