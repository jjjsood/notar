# The `notar` command on an empty base. The build context is the image tree
# that `tools/release/assets.sh package` writes, one directory per architecture.
FROM scratch
ARG TARGETARCH
COPY ${TARGETARCH}/ /
USER 65532:65532
WORKDIR /work
ENTRYPOINT ["/usr/local/bin/notar"]
LABEL org.opencontainers.image.title="notar" \
      org.opencontainers.image.description="Validates EN 16931 e-invoices: XRechnung and ZUGFeRD/Factur-X" \
      org.opencontainers.image.licenses="MPL-2.0"
