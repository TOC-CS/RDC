# Native file search

The optional Rust scanner accelerates literal line matching for both `rdc_file_search` and `rdc_code_context`. RDC still opens the authorized file, checks its size and binary content, and constructs the normal tool result. The scanner receives bytes and returns matching line numbers and byte offsets. Only the bounded list of previews crosses back to Python.

From an RDC source checkout, run the following with the target worker's virtual environment active and Cargo on PATH.

```sh
python scripts/install_native_search.py
```

Start a new worker process after installation. The installer builds the locked Rust crate offline and installs a versioned library in that Python environment. New workers use the Python implementation when the library is missing, incompatible, or has no matching ABI symbol. To revert, remove the installed library at the path the installer printed, then start a new worker. This procedure was tested in an isolated Apple Silicon worker environment.

Run the crate tests with `cargo test --locked --manifest-path native/search/Cargo.toml` and the worker integration test with `python -m unittest discover -s tests -p test_search_backend.py`.
