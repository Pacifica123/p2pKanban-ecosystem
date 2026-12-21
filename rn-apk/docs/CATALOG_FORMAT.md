# Контракт signed catalog и capsule

## Trust root

Trust root определяет допустимые Ed25519 public keys, threshold, validity/sequence policy и область доверия. Local P14 bootstrap trust root предназначен для development/acceptance и хранится в XDG data.

Production trust root должен быть независимо подготовлен и reviewed.

## Подписанный конверт каталога

Catalog подписывается domain-separated payload. Verification обязана завершиться до использования layer metadata.

Критичные свойства:

- schema/version;
- catalog sequence;
- signer key IDs и threshold;
- exact payload bytes;
- validity window/rollback policy;
- typed root identity.

## Layer manifest

Каждый layer содержит:

```text
id
kind
version
platform
archive { url, sha256, size, format, allowedRedirectHosts }
files[]
expose[]
entrypoints{}
dependencies[]
license
smoke
```

Archive digest проверяется до extraction. `files[]` фиксирует полный extracted inventory. Synthetic view строится только из объявленных `expose` paths.

`ExposePath.from="."` — специальный sentinel только для экспорта корня package payload. Пустой путь, абсолютный путь и `..` остаются запрещены.

## Bootstrap local artifact

`rn-apk bootstrap --artifact-dir DIR` не создаёт новый тип доверия. Для seed ищутся локальные кандидаты по upstream filename, seed ID или digest filename, после чего применяются те же max-size/SHA-256 правила.

Archive source в catalog остаётся pinned upstream source; локальный путь не сериализуется как доверенный URL.

## Gradle Wrapper

Wrapper анализируется статически:

- exact Gradle version;
- distribution URL как provenance fact;
- wrapper JAR SHA-256;
- optional `distributionSha256Sum`.

Compat runtime использует Gradle layer из catalog, а не запускает project wrapper download. Поэтому разные официальные URL одного pinned distribution не обязаны совпадать побайтно как строки.

## HostPack

HostPack описывает exact shell compatibility tuple:

```text
React Native version
architecture
JS engine
Hermes bytecode ABI
runtime ABI digest
compile/min/target SDK
requested ABI
capabilities
runtime payload inventory
```

Любая неоднозначность или несовпадение запрещает shell selection.

## License state

License receipt и Android SDK license overlay не являются immutable tool archive. Они хранятся отдельно как пользовательский state и только объявленно подключаются к synthetic view.

## Production catalog

P14 local catalog не заменяет production publisher process. Production lane должен независимо формировать payload inventory, проверять upstream provenance, подписывать catalog организационными keys и управлять rotation/rollback sequence.
