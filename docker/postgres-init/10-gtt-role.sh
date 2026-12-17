#!/bin/sh
# Creates the role and the database of GTT Cloud (ADR 0042). The postgres image runs this file once,
# on the first start, when the data folder is empty; later starts skip it.
#
# The server connects as `gtt`: it owns the database `gtt` and nothing more. It is not a superuser,
# so it cannot read files on the database host, run programs there, or change other databases. The
# superuser (POSTGRES_USER) stays for the operator only.
#
# The password comes from the secret file gtt_db_password. psql passes it as a variable, quoted by
# psql, so no character in it can change the SQL.
set -eu

password_file=/run/secrets/gtt_db_password
if [ ! -s "$password_file" ]; then
  echo "10-gtt-role.sh: $password_file is missing or empty" >&2
  exit 1
fi
gtt_password=$(cat "$password_file")

psql -v ON_ERROR_STOP=1 --username "$POSTGRES_USER" --dbname postgres \
  --set=gtt_password="$gtt_password" <<'SQL'
CREATE ROLE gtt LOGIN NOSUPERUSER NOCREATEDB NOCREATEROLE NOREPLICATION NOBYPASSRLS
  PASSWORD :'gtt_password';
CREATE DATABASE gtt OWNER gtt;
REVOKE ALL ON DATABASE gtt FROM PUBLIC;
SQL
