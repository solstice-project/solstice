### Fixes

- The TOML reader refuses a document nested more than 64 deep, the JSON reader's limit, where a
  file of a few hundred thousand `[` overflowed the stack; dotted keys and headers count too.
  (#4, @dmjb)
