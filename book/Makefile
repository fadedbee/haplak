# Publish — build markdown books into PDF, EPUB, AZW3 and print-on-demand PDFs.
#
# outputs/ layout (deliverables only; LaTeX intermediates live under build/):
#   outputs/<book>/common/<book>.epub            country-agnostic ebooks
#   outputs/<book>/common/<book>.azw3
#   outputs/<book>/<US|UK>/<book>.pdf            per-market reading PDF
#   outputs/<book>/<US|UK>/<PUBLISHER>/interior.pdf   POD interior
#   outputs/<book>/<US|UK>/<PUBLISHER>/cover.pdf      POD wraparound cover
#
# Targets:
#   make / make all       build everything for all books
#   make <book>           build everything for one book
#   make reading-<book>   just the per-market reading PDFs
#   make print            POD files for all print-enabled books
#   make print-<book>     POD files for one book
#   make install          apt-get all required tools (Debian 13)
#   make check-tools      verify the tools are installed
#   make clean            remove outputs/ and build/

# Discover books dynamically: every directory under inputs/ is a book.
BOOKS := $(notdir $(wildcard inputs/*))

# Supported markets and the print-on-demand publishers.
COUNTRIES  := US UK
PUBLISHERS := KDP IngramSpark Lulu

# Reading-PDF paper size per market.
READING_PAPER_US := letter
READING_PAPER_UK := a4

PANDOC     := pandoc
LATEXMK    := latexmk
XELATEX    := xelatex
EBOOKCONV  := ebook-convert
GS         := gs
PDFINFO    := pdfinfo

OUTPUT_DIR := outputs
BUILD_DIR  := build
HIGHLIGHT  := tango

# Pandoc filters for every book: listings taken from code/ (include.lua), then callouts,
# boxes and sidebars (boxes.lua). A book without those simply doesn't use them.
FILTERS    := --lua-filter filters/include.lua --lua-filter filters/boxes.lua
# The code the listings come from (the book's stages), so a changed file rebuilds the book.
CODE       := $(shell find code -name target -prune -o -name .haplak -prune -o -name .forward -prune -o -type f -print 2>/dev/null)
# What every output depends on besides a book's own files.
SHARED     := $(wildcard templates/*) $(wildcard filters/*) $(CODE)

# Packages installed by `make install` (apt, Debian 13).
APT_PACKAGES := \
	pandoc \
	texlive-xetex \
	latexmk \
	texlive-latex-recommended \
	texlive-latex-extra \
	texlive-fonts-recommended \
	texlive-science \
	texlive-pictures \
	ghostscript \
	poppler-utils \
	calibre \
	make

# cfg_bool(book,key) -> value of a top-level boolean YAML key, or empty.
cfg_bool = $(strip $(shell awk -F'[:#]' '$$1=="$(2)"{gsub(/[ \t\r]/,"",$$2); print $$2}' config/$(1).yaml 2>/dev/null))

# cfg_raw(book,key) -> value with internal spaces preserved (for lists/trims).
cfg_raw = $(strip $(shell awk -F'[:#]' '$$1=="$(2)"{v=$$2; gsub(/^[ \t]+|[ \t\r"]+$$/,"",v); print v; exit}' config/$(1).yaml 2>/dev/null))

comma := ,
# The build's date, for a draft's title page (12 December 2026).
TODAY := $(shell LC_ALL=C date +'%-d %B %Y')
# The same, as the EPUB's dc:date wants it (its title page shows the version line instead).
ISO_TODAY := $(shell date +%F)

.PHONY: all install check-tools clean print check check-code check-includes check-reference check-appG $(BOOKS)

all: $(BOOKS)

# Build every print-enabled book's POD files.
print: $(foreach b,$(BOOKS),print-$(b))

# --- Per-book rules ----------------------------------------------------------
define BOOK_rules
# $(1) = book name
SRC_$(1)       := $$(sort $$(wildcard inputs/$(1)/*.md))
IMG_$(1)       := $$(wildcard inputs/$(1)/images/*)
COUNTRIES_$(1) := $$(or $$(call cfg_raw,$(1),countries),$(COUNTRIES))
# The version the book follows (`version_from`: a Cargo.toml, relative to book/), shown on its
# title page as its date, with the build's date while it's a draft (`draft: true`).
VERSION_FROM_$(1) := $$(call cfg_raw,$(1),version_from)
VERSION_$(1)      := $$(if $$(VERSION_FROM_$(1)),$$(shell sed -n 's/^version = "\(.*\)"/\1/p' $$(VERSION_FROM_$(1)) | head -1))
TITLE_DATE_$(1)   := $$(if $$(VERSION_$(1)),Version $$(VERSION_$(1))$$(if $$(filter true,$$(call cfg_bool,$(1),draft)),$$(comma) a draft of $(TODAY)))
META_$(1)         := $$(if $$(TITLE_DATE_$(1)),-M 'date=$$(TITLE_DATE_$(1))')

# Aggregate: `make <book>` builds ebooks + reading PDFs + POD (if enabled).
.PHONY: $(1) reading-$(1) print-$(1) $(1).epub $(1).azw3
$(1): $(OUTPUT_DIR)/$(1)/common/$(1).epub $(OUTPUT_DIR)/$(1)/common/$(1).azw3 reading-$(1) print-$(1)
$(1).epub: $(OUTPUT_DIR)/$(1)/common/$(1).epub
$(1).azw3: $(OUTPUT_DIR)/$(1)/common/$(1).azw3

reading-$(1): $$(foreach c,$$(COUNTRIES_$(1)),$(OUTPUT_DIR)/$(1)/$$(c)/$(1).pdf)

print-$(1): $$(if $$(filter true,$$(call cfg_bool,$(1),print)),\
	$$(foreach c,$$(COUNTRIES_$(1)),$$(foreach p,$(PUBLISHERS),\
		$(OUTPUT_DIR)/$(1)/$$(c)/$$(p)/interior.pdf \
		$(OUTPUT_DIR)/$(1)/$$(c)/$$(p)/cover.pdf)),)

# EPUB (country-agnostic) via Pandoc.
$(OUTPUT_DIR)/$(1)/common/$(1).epub: $$(SRC_$(1)) config/$(1).yaml $$(VERSION_FROM_$(1)) $$(SHARED) $$(IMG_$(1))
	@mkdir -p $(OUTPUT_DIR)/$(1)/common
	@mkdir -p $(BUILD_DIR)/$(1)
	@echo '<dc:date>$(ISO_TODAY)</dc:date>' > $(BUILD_DIR)/$(1)/epub-metadata.xml
	$$(PANDOC) $$(SRC_$(1)) \
		--metadata-file=config/$(1).yaml \
		$$(META_$(1)) \
		--resource-path=inputs/$(1) \
		--highlight-style=$$(HIGHLIGHT) \
		$(FILTERS) \
		--mathml \
		--epub-metadata=$(BUILD_DIR)/$(1)/epub-metadata.xml \
		--css templates/epub.css \
		$$(if $$(filter true,$$(call cfg_bool,$(1),toc)),--toc,) \
		-o $$@

# AZW3 (country-agnostic) from the EPUB via Calibre.
$(OUTPUT_DIR)/$(1)/common/$(1).azw3: $(OUTPUT_DIR)/$(1)/common/$(1).epub
	$$(EBOOKCONV) $$< $$@
endef

$(foreach b,$(BOOKS),$(eval $(call BOOK_rules,$(b))))

# --- Per-(book, country) rules: reading PDF + print-base interior ------------
define BC_rules
# $(1) = book, $(2) = country
TRIM_$(1)_$(2) := $$(call cfg_raw,$(1),trim_$(2))
TW_$(1)_$(2)   := $$(word 1,$$(TRIM_$(1)_$(2)))
TH_$(1)_$(2)   := $$(word 2,$$(TRIM_$(1)_$(2)))

# Reading PDF — per-market paper size, hyperlinked screen copy.
$(OUTPUT_DIR)/$(1)/$(2)/$(1).pdf: $$(SRC_$(1)) config/$(1).yaml $$(VERSION_FROM_$(1)) $$(SHARED) $$(IMG_$(1))
	@mkdir -p $(BUILD_DIR)/$(1)/$(2)/reading $(OUTPUT_DIR)/$(1)/$(2)
	$$(PANDOC) $$(SRC_$(1)) \
		--metadata-file=config/$(1).yaml \
		$$(META_$(1)) \
		--resource-path=inputs/$(1) \
		--highlight-style=$$(HIGHLIGHT) \
		$(FILTERS) \
		-H templates/boxes.tex \
		--standalone \
		-V papersize=$(READING_PAPER_$(2)) \
		$$(if $$(filter true,$$(call cfg_bool,$(1),toc)),--toc,) \
		$$(if $$(filter true,$$(call cfg_bool,$(1),index)),-H templates/index-header.tex -A templates/index-after.tex,) \
		-o $(BUILD_DIR)/$(1)/$(2)/reading/$(1).tex
	@if [ -n "$$(IMG_$(1))" ]; then mkdir -p $(BUILD_DIR)/$(1)/$(2)/reading/images && cp -f inputs/$(1)/images/* $(BUILD_DIR)/$(1)/$(2)/reading/images/; fi
	$$(LATEXMK) -xelatex -interaction=nonstopmode -halt-on-error -cd $(BUILD_DIR)/$(1)/$(2)/reading/$(1).tex
	cp $(BUILD_DIR)/$(1)/$(2)/reading/$(1).pdf $$@

# Print-base interior — trim-size, RGB, print-tuned. Shared by all publishers.
$(BUILD_DIR)/$(1)/$(2)/$(1)-print.pdf: $$(SRC_$(1)) config/$(1).yaml $$(VERSION_FROM_$(1)) $$(SHARED) $$(IMG_$(1))
	@mkdir -p $(BUILD_DIR)/$(1)/$(2)
	$$(PANDOC) $$(SRC_$(1)) \
		--metadata-file=config/$(1).yaml \
		$$(META_$(1)) \
		--resource-path=inputs/$(1) \
		--highlight-style=$$(HIGHLIGHT) \
		$(FILTERS) \
		-H templates/boxes.tex \
		--standalone \
		-V documentclass=book -V classoption=twoside \
		-V papersize= \
		-V geometry:paperwidth=$$(TW_$(1)_$(2))in \
		-V geometry:paperheight=$$(TH_$(1)_$(2))in \
		-V geometry:inner=0.875in -V geometry:outer=0.625in \
		-V geometry:top=0.75in -V geometry:bottom=0.75in \
		$$(if $$(filter true,$$(call cfg_bool,$(1),toc)),--toc,) \
		$$(if $$(filter true,$$(call cfg_bool,$(1),index)),-H templates/index-header.tex -A templates/index-after.tex,) \
		-H templates/print.tex \
		-o $(BUILD_DIR)/$(1)/$(2)/$(1)-print.tex
	@if [ -n "$$(IMG_$(1))" ]; then mkdir -p $(BUILD_DIR)/$(1)/$(2)/images && cp -f inputs/$(1)/images/* $(BUILD_DIR)/$(1)/$(2)/images/; fi
	$$(LATEXMK) -xelatex -interaction=nonstopmode -halt-on-error -cd $(BUILD_DIR)/$(1)/$(2)/$(1)-print.tex
endef

$(foreach b,$(BOOKS),$(foreach c,$(COUNTRIES),$(eval $(call BC_rules,$(b),$(c)))))

# --- Per-(book, country, publisher) POD rules --------------------------------
define BCP_rules
# $(1) = book, $(2) = country, $(3) = publisher

# Interior: KDP keeps RGB base; IngramSpark/Lulu convert to PDF/X-1a CMYK.
$(OUTPUT_DIR)/$(1)/$(2)/$(3)/interior.pdf: $(BUILD_DIR)/$(1)/$(2)/$(1)-print.pdf tools/pdfx.sh
	@mkdir -p $(OUTPUT_DIR)/$(1)/$(2)/$(3)
	$$(if $$(filter KDP,$(3)),cp $$< $$@,tools/pdfx.sh $$< $$@ "$(1) $(2) interior ($(3))")

# Cover: spine width from the interior base's page count + country trim.
$(OUTPUT_DIR)/$(1)/$(2)/$(3)/cover.pdf: $(BUILD_DIR)/$(1)/$(2)/$(1)-print.pdf tools/make-cover.sh templates/cover.tex.in tools/pdfx.sh config/$(1).yaml
	@mkdir -p $(OUTPUT_DIR)/$(1)/$(2)/$(3)
	tools/make-cover.sh $(1) $(3) $(2) $$(TW_$(1)_$(2)) $$(TH_$(1)_$(2)) $$< $$@
endef

$(foreach b,$(BOOKS),$(foreach c,$(COUNTRIES),$(foreach p,$(PUBLISHERS),$(eval $(call BCP_rules,$(b),$(c),$(p))))))

# --- Checking the haplak book --------------------------------------------------
# `make check` builds and tests the stages (all of them, or STAGES="ch02 ch03"), runs a
# stage's check.sh if it has one (a real cluster, driven with curl), checks
# that every listing's file and anchor exist, that Appendix G's stage (appG) differs from
# ch22's only by its queries, and builds the book's UK reading PDF and EPUB. A chapter isn't
# finished until it passes.
STAGES ?= $(sort $(notdir $(wildcard code/ch*))) appG
CHECK_BOOK := haplak-book

check: check-code check-includes check-reference check-appG $(OUTPUT_DIR)/$(CHECK_BOOK)/UK/$(CHECK_BOOK).pdf $(OUTPUT_DIR)/$(CHECK_BOOK)/common/$(CHECK_BOOK).epub
	@echo "check: stages $(STAGES), their listings and $(CHECK_BOOK) are good"

# Whether a stage's src/pure names only pure code (haplak-cli's command, from this workspace).
CHECK_PURE := cargo run -q --manifest-path ../../haplak-cli/Cargo.toml -- check-pure

# One stage at a time: every stage's binary is called shop, so two built together would
# write the same file. Each stage's own build output (its many test binaries) is removed once
# it passes, keeping the shared dependencies: every stage's at once don't fit on the disk.
check-code:
	cd code && for s in $(STAGES); do \
		cargo test -q -p shop-$$s && cargo clippy -q --all-targets -p shop-$$s -- -D warnings && $(CHECK_PURE) $$s || exit 1; \
		for c in $$s/check*.sh; do if [ -x $$c ]; then $$c || exit 1; fi; done; \
		cargo clean -q -p shop-$$s; \
	done

# Appendix E names every flag of the last stage's binary.
check-reference:
	tools/check-reference.sh

# Appendix G's stage is ch22's, with `query!` in place of some reads, and nothing else.
check-appG:
	tools/check-appG.sh

check-includes:
	$(PANDOC) $(sort $(wildcard inputs/$(CHECK_BOOK)/*.md)) $(FILTERS) -t native -o /dev/null

# --- Tooling -----------------------------------------------------------------
install:
	sudo apt-get update
	sudo apt-get install -y $(APT_PACKAGES)

check-tools:
	@ok=1; \
	for t in $(PANDOC) $(LATEXMK) $(XELATEX) $(EBOOKCONV) $(GS) $(PDFINFO); do \
		if command -v $$t >/dev/null 2>&1; then \
			printf '  ok   %-12s %s\n' "$$t" "$$($$t --version 2>/dev/null | head -n1)"; \
		else \
			printf '  MISSING %s\n' "$$t"; ok=0; \
		fi; \
	done; \
	[ $$ok -eq 1 ] || { echo "Some tools are missing — run 'make install'."; exit 1; }

clean:
	rm -rf $(OUTPUT_DIR) $(BUILD_DIR)
