#!/bin/sh
# Runs in each machine of ./check-install, as root. Asks for the next command, runs it, and sends back what it said.
name=$(hostname) from=http://10.0.2.100:81
while :; do
  curl -fsS -D /run/about -o /run/next "$from/next/$name" 2>/dev/null || { sleep 1; continue; }
  id=$(tr -d '\r' < /run/about | sed -n 's/^x-id: //Ip')
  code=0
  sh /run/next > /run/said 2>&1 < /dev/null || code=$?
  curl -fsS -o /dev/null --retry 5 --retry-all-errors --data-binary @/run/said "$from/done/$name/$id-$code"
done
