# Used by Fedora Copr's "make_srpm" build method:
#   make -f .copr/Makefile srpm outdir=<dir> spec=<spec>
# The RPM build itself downloads the crates in Cargo.lock (networking on).

TOP     := $(abspath $(dir $(lastword $(MAKEFILE_LIST)))/..)
outdir  ?= $(TOP)/dist
NAME    := ouroboros-studio
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' $(TOP)/Cargo.toml | head -1)
SPEC    := $(TOP)/packaging/$(NAME).spec

srpm:
	dnf -y install git-core rpm-build
	git config --global --add safe.directory '*'
	mkdir -p $(outdir)
	git -C $(TOP) archive --format=tar.gz --prefix=$(NAME)-$(VERSION)/ \
		-o $(outdir)/$(NAME)-$(VERSION).tar.gz HEAD
	# write the version into the spec itself, so rebuilding the source RPM
	# (as Copr's mock does) keeps it
	sed 's/^%global fallback_version .*/%global fallback_version $(VERSION)/' \
		$(SPEC) > $(outdir)/$(NAME).spec
	rpmbuild -bs $(outdir)/$(NAME).spec \
		--define "pkg_version $(VERSION)" \
		--define "_sourcedir $(outdir)" \
		--define "_srcrpmdir $(outdir)"

.PHONY: srpm
