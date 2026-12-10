#!/bin/sh
# Lift the overrides: each value is what its provider says again, at once.
for leaf in kubecontext:final.context kubecontext:final.namespace aws:final.profile aws:final.region \
  aws:final.expiration gcloud:final.project gcloud:final.account; do
  comb rm --global "$leaf"
done
