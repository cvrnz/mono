#!/bin/bash
# A stand-in for oc, for trying the OpenShift connection without a cluster: one project "test"
# with the pod "web-5f6d-abcde" (container "app", Deployment "web"), which is really the Docker
# container named by $MONO_FAKE_OC_CONTAINER. Set "Path to oc" (or mono-host's "oc") to this file.
C=${MONO_FAKE_OC_CONTAINER:?set MONO_FAKE_OC_CONTAINER to a running Docker container}
case "$1" in
  config) echo -n test ;;
  get) cat <<J
{"items":[{"metadata":{"name":"web-5f6d-abcde","labels":{"pod-template-hash":"5f6d"},"ownerReferences":[{"kind":"ReplicaSet","name":"web-5f6d","controller":true}]},
"spec":{"containers":[{"name":"app","image":"jellyfin/jellyfin"}]},
"status":{"phase":"Running","containerStatuses":[{"name":"app","ready":true,"restartCount":0,"state":{"running":{}}}]}}]}
J
  ;;
  exec) shift; i=""; [ "$1" = -i ] && { i=-i; shift; }
    while [ "$1" != -- ]; do shift; done; shift
    exec docker exec $i $C "$@" ;;
  cp) shift; args=(); while [ $# -gt 0 ]; do case "$1" in -n|-c) shift 2;; *) args+=("${1/web-5f6d-abcde:/$C:}"); shift;; esac; done
    exec docker cp "${args[@]}" ;;
esac
