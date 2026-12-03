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
KEY="$OUT/$TAG.mldsa"
a() { "$AWS" --region "$REGION" "$@"; }
# Post-quantum SSH only (scripts/pq_ssh.py says why): OpenSSH 10.6 here (PQ_SSH, else Homebrew's),
# ML-KEM key exchange, ssh-mldsa44-ed25519 host and login keys. The box builds OpenSSH 10.6 at boot
# (scripts/openssh-pq.sh); its login key goes in through user-data, since EC2 key pairs are RSA or Ed25519.
HERE=$(cd "$(dirname "$0")" && pwd)
PQ_SSH=${PQ_SSH:-/opt/homebrew/opt/openssh/bin/ssh}
PQ_OPTS=(-o Ciphers=chacha20-poly1305@openssh.com,aes256-gcm@openssh.com -o KexAlgorithms=mlkem768x25519-sha256 -o HostKeyAlgorithms=ssh-mldsa44-ed25519 -o PubkeyAcceptedAlgorithms=ssh-mldsa44-ed25519
  -o CASignatureAlgorithms=ssh-mldsa44-ed25519 -o IdentitiesOnly=yes)
tags="ResourceType=instance,Tags=[{Key=Name,Value=$TAG},{Key=Owner,Value=fin:baselines},{Key=AutoTerminate,Value=115min}]"

case "${1:-}" in
launch)
  "$PQ_SSH" -Q key | grep -qx ssh-mldsa44-ed25519 || { echo "$PQ_SSH lacks ssh-mldsa44-ed25519: brew install openssh, or set PQ_SSH" >&2; exit 1; }
  [ -f "$KEY" ] || "$(dirname "$PQ_SSH")/ssh-keygen" -q -t mldsa44-ed25519 -N '' -f "$KEY"
  rm -f "$OUT/known_hosts"
  sg=$(a ec2 describe-security-groups --filters Name=group-name,Values=$TAG --query 'SecurityGroups[0].GroupId' --output text)
  if [ "$sg" = None ]; then
    sg=$(a ec2 create-security-group --group-name $TAG --description "fin:baselines macbox proof" \
      --tag-specifications "ResourceType=security-group,Tags=[{Key=Owner,Value=fin:baselines}]" --query GroupId --output text)
    a ec2 authorize-security-group-ingress --group-id "$sg" --protocol tcp --port 22 --cidr "$(curl -s https://checkip.amazonaws.com)/32" >/dev/null
  fi
  # A public subnet (its route table sends 0.0.0.0/0 to an internet gateway) in an AZ that offers $TYPE:
  # the default VPC here also holds private subnets behind a NAT, where SSH from outside can't reach.
  if [ -z "${SUBNET:-}" ]; then
    vpc=$(a ec2 describe-security-groups --group-ids "$sg" --query 'SecurityGroups[0].VpcId' --output text)
    azs=$(a ec2 describe-instance-type-offerings --location-type availability-zone --filters Name=instance-type,Values=$TYPE --query 'InstanceTypeOfferings[].Location' --output text | tr '\t' ' ')
    for s in $(a ec2 describe-subnets --filters Name=vpc-id,Values=$vpc Name=map-public-ip-on-launch,Values=true --query 'Subnets[].[SubnetId,AvailabilityZone]' --output text | awk '{print $1":"$2}'); do
      id=${s%%:*}; az=${s#*:}; case " $azs " in *" $az "*) ;; *) continue ;; esac
      gw=$(a ec2 describe-route-tables --filters Name=association.subnet-id,Values=$id --query 'RouteTables[].Routes[?DestinationCidrBlock==`0.0.0.0/0`].GatewayId' --output text)
      case "$gw" in igw-*) SUBNET=$id; break ;; esac
    done
    [ -n "${SUBNET:-}" ] || { echo "no public subnet offering $TYPE in $vpc" >&2; exit 1; }
  fi
  echo "subnet $SUBNET" | tee -a "$OUT/launch.log"
  ami=$(a ssm get-parameter --name /aws/service/canonical/ubuntu/server/24.04/stable/current/amd64/hvm/ebs-gp3/ami-id --query Parameter.Value --output text)
  # Hard stop: the instance powers off (=terminates) 115 minutes after boot, whatever happens here.
  ud=$(printf '#!/bin/bash\nshutdown -h +115 "fin:baselines 2h limit"\nexport DEBIAN_FRONTEND=noninteractive\napt-get update -qq\n'
       printf 'apt-get install -y -qq build-essential curl ca-certificates zlib1g-dev libssl-dev libpam0g-dev\n'
       printf "cat > /root/openssh-pq.sh <<'OPENSSH_PQ'\n"; cat "$HERE/../openssh-pq.sh"
       printf 'OPENSSH_PQ\nsh /root/openssh-pq.sh server ubuntu %q\n' "$(cat "$KEY.pub")")
  market=(); [ "$MARKET" = spot ] && market=(--instance-market-options 'MarketType=spot,SpotOptions={SpotInstanceType=one-time,InstanceInterruptionBehavior=terminate}')
  a ec2 run-instances --image-id "$ami" --instance-type "$TYPE" --security-group-ids "$sg" --subnet-id "$SUBNET" \
    --instance-initiated-shutdown-behavior terminate ${market[@]+"${market[@]}"} \
    --block-device-mappings 'DeviceName=/dev/sda1,Ebs={VolumeSize=250,VolumeType=gp3,DeleteOnTermination=true}' \
    --tag-specifications "$tags" "ResourceType=volume,Tags=[{Key=Owner,Value=fin:baselines}]" \
    --user-data "$ud" --query 'Instances[0].[InstanceId,LaunchTime]' --output text 2>&1 | tee -a "$OUT/launch.log"
  ;;
ssh)
  shift; ip=$(a ec2 describe-instances --filters Name=tag:Name,Values=$TAG Name=instance-state-name,Values=running --query 'Reservations[0].Instances[0].PublicIpAddress' --output text)
  "$PQ_SSH" "${PQ_OPTS[@]}" -i "$KEY" -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile="$OUT/known_hosts" -o ServerAliveInterval=30 ubuntu@"$ip" "$@" ;;
terminate)
  ids=$(a ec2 describe-instances --filters Name=tag:Name,Values=$TAG Name=instance-state-name,Values=pending,running,stopping,stopped --query 'Reservations[].Instances[].InstanceId' --output text)
  # a metal instance takes 15 to 25 minutes to reach terminated; one waiter gives up after 10
  [ -n "$ids" ] && a ec2 terminate-instances --instance-ids $ids >/dev/null && { a ec2 wait instance-terminated --instance-ids $ids || a ec2 wait instance-terminated --instance-ids $ids || a ec2 wait instance-terminated --instance-ids $ids; }
  a ec2 delete-security-group --group-name $TAG 2>/dev/null || true
  a ec2 delete-key-pair --key-name $TAG 2>/dev/null || true   # left by older versions of this script
  "$0" status ;;
status)
  a ec2 describe-instances --filters Name=tag:Owner,Values=fin:baselines --query 'Reservations[].Instances[].[InstanceId,InstanceType,State.Name,LaunchTime]' --output text
  a ec2 describe-volumes --filters Name=tag:Owner,Values=fin:baselines --query 'Volumes[].[VolumeId,State]' --output text
  a ec2 describe-security-groups --filters Name=group-name,Values=$TAG --query 'SecurityGroups[].GroupId' --output text
  a ec2 describe-key-pairs --filters Name=key-name,Values=$TAG --query 'KeyPairs[].KeyName' --output text ;;
*) echo "usage: $0 launch|ssh <cmd>|terminate|status" >&2; exit 2 ;;
esac
