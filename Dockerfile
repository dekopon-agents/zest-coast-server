# Copies in the binaries CI built and tried, one per platform. Nothing is compiled here.
FROM scratch
LABEL org.opencontainers.image.source=https://github.com/dekopon-agents/zest-coast-server
ARG TARGETARCH
COPY --chmod=0755 dist/${TARGETARCH}/zest-coast-server /zest-coast-server
USER 65532:65532
EXPOSE 8080 9090
ENTRYPOINT ["/zest-coast-server"]
