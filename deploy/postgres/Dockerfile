# PostgreSQL with the German Hunspell dictionary for the full-text search configuration
# german_compound (splits compound words). pg_updatedicts (postgresql-common) converts the
# dictionary of hunspell-de-de and links de_de.dict and de_de.affix into tsearch_data.
FROM postgres:17
RUN apt-get update \
 && apt-get install -y --no-install-recommends hunspell-de-de \
 && pg_updatedicts \
 && test -e "/usr/share/postgresql/$PG_MAJOR/tsearch_data/de_de.dict" \
 && rm -rf /var/lib/apt/lists/*
