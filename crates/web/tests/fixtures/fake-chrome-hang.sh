#!/bin/sh
# A fake browser that never answers on the DevTools pipe. It records its
# process group id (its own pid: the launcher makes it a group leader) and its
# profile directory, then sleeps with a child so the test can check that the
# whole group is killed.
for arg in "$@"; do
  case "$arg" in
    --fake-pid-file=*) echo "$$" > "${arg#--fake-pid-file=}" ;;
    --fake-profile-file=*) ;;
    --user-data-dir=*) profile="${arg#--user-data-dir=}" ;;
  esac
done
for arg in "$@"; do
  case "$arg" in
    --fake-profile-file=*)
      echo "$profile" > "${arg#--fake-profile-file=}"
      ls -ld "$profile" | cut -c1-10 >> "${arg#--fake-profile-file=}" ;;
  esac
done
sleep 600 &
wait
