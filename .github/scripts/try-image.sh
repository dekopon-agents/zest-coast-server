#!/usr/bin/env bash
# Starts an image the way it runs for real, asks if it is well, plays a race on it and stops it.
set -euo pipefail
image=$1
id=$(docker run -d --read-only --cap-drop ALL --security-opt no-new-privileges --memory 128m "$image")
trap 'docker logs "$id"; docker rm -f "$id" > /dev/null' EXIT
[[ $(docker inspect "$id" --format '{{.Config.User}}') == 65532:65532 ]]
address=$(docker inspect "$id" --format '{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}')
curl -fsS --retry 10 --retry-connrefused --retry-delay 1 "http://$address:8080/healthz"
docker run --rm --read-only "$image" bots --url "ws://$address:8080/play" --rooms 2 --seconds 60
curl -fsS "http://$address:9090/metrics" | grep '^zest_rooms_opened_total 2$'
docker stop --time 20 "$id" > /dev/null
[[ $(docker inspect "$id" --format '{{.State.ExitCode}}') == 0 ]]
