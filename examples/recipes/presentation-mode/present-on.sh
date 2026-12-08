#!/bin/sh
# Blank the cloud identities in every prompt, in every directory, until present-off.sh. A :final put sits above
# every other layer, so no template, memo or Source can show through it.
for leaf in kubecontext:final.context kubecontext:final.namespace aws:final.profile aws:final.region \
  aws:final.expiration gcloud:final.project gcloud:final.account; do
  comb put --global "$leaf" '""'
done
