ARG BASE
FROM ${BASE}
RUN apt-get update -qq && apt-get install -y --no-install-recommends python3-venv time \
    && rm -rf /var/lib/apt/lists/*
ENV PATH="/opt/bench/bin:${PATH}" TIKTOKEN_CACHE_DIR=/opt/encodings
RUN python3 -m venv /opt/bench \
    && pip install --no-cache-dir --only-binary=:all: tiktoken==0.14.0 \
    && python -c "import tiktoken; tiktoken.get_encoding('o200k_base')" \
    && chmod -R a+rX /opt/encodings
