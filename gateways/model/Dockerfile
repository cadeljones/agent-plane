FROM golang:1.26-alpine@sha256:d8fb4fff81351d1107e8cf6e1e542e556dcb78bb55e70631c65813e4a4e685dd AS build
WORKDIR /build
COPY go.mod main.go stream.go ./
COPY routing ./routing
RUN CGO_ENABLED=0 go build -trimpath -o /gateway .

FROM maximhq/bifrost:v2.9.0@sha256:39bd5dd8eb9c827e23521d8814b7b620e68b6a85e5ba6c6f49f59180893870f5
COPY --from=build /gateway /app/gateway
COPY config.json catalog.json /app/ap/
USER 1000:0
ENTRYPOINT ["/app/gateway"]
