#!/bin/bash
# MacBox hardware proof on EC2: one tagged, self-terminating g4dn.metal (x86-64, KVM, NVIDIA T4).
# Runs macbox init/doctor/build only; never `macbox create` (no macOS or Xcode is downloaded).
#   launch | ssh <cmd> | terminate | status
set -euo pipefail
export AWS_PAGER=""
AWS=${AWS:-/opt/homebrew/bin/aws}
REGION=${REGION:-us-east-1}
TYPE=${TYPE:-g4dn.metal}
MARKET=${MARKET:-on-demand}          # on-demand | spot
TAG=fin-baselines-macbox
OUT=${OUT:-$MAKO_THREAD_DATA_DIR/baselines/macbox}
mkdir -p "$OUT"
KEY="$OUT/$TAG.pem"
a() { "$AWS" --region "$REGION" "$@"; }
tags="ResourceType=instance,Tags=[{Key=Name,Value=$TAG},{Key=Owner,Value=fin:baselines},{Key=AutoTerminate,Value=115min}]"

case "${1:-}" in
launch)
  [ -f "$KEY" ] || { a ec2 create-key-pair --key-name $TAG --tag-specifications "ResourceType=key-pair,Tags=[{Key=Owner,Value=fin:baselines}]" --query KeyMaterial --output text >"$KEY"; chmod 600 "$KEY"; }
  sg=$(a ec2 describe-security-groups --filters Name=group-name,Values=$TAG --query 'SecurityGroups[0].GroupId' --output text)
  if [ "$sg" = None ]; then
    sg=$(a ec2 create-security-group --group-name $TAG --description "fin:baselines macbox proof" \
      --tag-specifications "ResourceType=security-group,Tags=[{Key=Owner,Value=fin:baselines}]" --query GroupId --output text)
    a ec2 authorize-security-group-ingress --group-id "$sg" --protocol tcp --port 22 --cidr "$(curl -s https://checkip.amazonaws.com)/32" >/dev/null
  fi
  ami=$(a ssm get-parameter --name /aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id --query Parameter.Value --output text)
  # Hard stop: the instance powers off (=terminates) 115 minutes after boot, whatever happens here.
  ud=$(printf '#!/bin/bash\nshutdown -h +115 "fin:baselines 2h limit"\n')
  market=(); [ "$MARKET" = spot ] && market=(--instance-market-options 'MarketType=spot,SpotOptions={SpotInstanceType=one-time,InstanceInterruptionBehavior=terminate}')
  a ec2 run-instances --image-id "$ami" --instance-type "$TYPE" --key-name $TAG --security-group-ids "$sg" \
    --instance-initiated-shutdown-behavior terminate ${market[@]+"${market[@]}"} \
    --block-device-mappings 'DeviceName=/dev/sda1,Ebs={VolumeSize=250,VolumeType=gp3,DeleteOnTermination=true}' \
    --tag-specifications "$tags" "ResourceType=volume,Tags=[{Key=Owner,Value=fin:baselines}]" \
    --user-data "$ud" --query 'Instances[0].[InstanceId,LaunchTime]' --output text 2>&1 | tee -a "$OUT/launch.log"
  ;;
ssh)
  shift; ip=$(a ec2 describe-instances --filters Name=tag:Name,Values=$TAG Name=instance-state-name,Values=running --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)
  ssh -i "$KEY" -o StrictHostKeyChecking=accept-new -o ServerAliveInterval=30 ubuntu@"$ip" "$@" ;;
terminate)
  ids=$(a ec2 describe-instances --filters Name=tag:Name,Values=$TAG Name=instance-state-name,Values=pending,running,stopping,stopped --query 'Reservations[].Instances[].InstanceId' --output text)
  [ -n "$ids" ] && a ec2 terminate-instances --instance-ids $ids && a ec2 wait instance-terminated --instance-ids $ids
  a ec2 delete-security-group --group-name $TAG 2>/dev/null || true
  a ec2 delete-key-pair --key-name $TAG || true
  "$0" status ;;
status)
  a ec2 describe-instances --filters Name=tag:Owner,Values=fin:baselines --query 'Reservations[].Instances[].[InstanceId,InstanceType,State.Name,LaunchTime]' --output text
  a ec2 describe-volumes --filters Name=tag:Owner,Values=fin:baselines --query 'Volumes[].[VolumeId,State]' --output text
  a ec2 describe-security-groups --filters Name=group-name,Values=$TAG --query 'SecurityGroups[].GroupId' --output text
  a ec2 describe-key-pairs --filters Name=key-name,Values=$TAG --query 'KeyPairs[].KeyName' --output text ;;
*) echo "usage: $0 launch|ssh <cmd>|terminate|status" >&2; exit 2 ;;
esac
