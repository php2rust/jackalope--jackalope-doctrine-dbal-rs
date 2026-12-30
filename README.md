<a href="https://php2rust.io"><img src="https://raw.githubusercontent.com/php2rust/.github/main/php2rust.svg" alt="php2rust — PHP to Rust" width="360" height="88"></a>

[Website](https://php2rust.io) · [All projects](https://github.com/php2rust)

_php2rust is an independent project. It is not affiliated with, or endorsed by, the authors of the original PHP software._

# jackalope--jackalope-doctrine-dbal-rs

## Purpose

The main purpose of php2rust is to support the migration of applications
built on PHP's Symfony framework to Rust. The long-term goal is to replace
all non-Rust code in those applications while preserving application behavior.

Dependencies are ported as separate projects to keep the code modular,
reduce complexity, and make each component easier to develop and maintain.

**These ports are migration components, not drop-in replacements for PHP
packages.** They provide building blocks for converting applications to Rust;
they are not intended to be installed in an existing PHP application as
package substitutes. Supported behavior is limited to each project's
documented scope.

An unofficial Rust port of [jackalope/jackalope-doctrine-dbal](https://github.com/jackalope/jackalope-doctrine-dbal). The upstream revision and current scope are recorded in `parity/packages.tsv` and the [port notes](docs/port.md).

Not affiliated with or endorsed by the Jackalope project. jackalope-doctrine-dbal has two licences, MIT and Apache-2.0; this port uses the MIT licence. See LICENSE and LICENSE-UPSTREAM for the licences and copyright notices.

