# Spec Delta

## ADDED Requirements

### Requirement: Public base path is an absolute URL path
`PUBLIC_BASE_PATH` SHALL be optional; when it is not set, the service uses no prefix. When it is set, it SHALL start with `/`, SHALL NOT end with `/`, and SHALL contain only letters, digits, `-`, `.`, `_`, `~` and `/`. Otherwise Event Service SHALL refuse to start and name `PUBLIC_BASE_PATH` with every other invalid variable.

#### Scenario: Not set
- **WHEN** Event Service starts without `PUBLIC_BASE_PATH`
- **THEN** it starts with no base path

#### Scenario: Valid value
- **WHEN** Event Service starts with `PUBLIC_BASE_PATH=/aura`
- **THEN** it uses `/aura` as the base path

#### Scenario: Nested path
- **WHEN** Event Service starts with `PUBLIC_BASE_PATH=/teams/aura`
- **THEN** it uses `/teams/aura` as the base path

#### Scenario: Missing leading slash
- **WHEN** Event Service starts with `PUBLIC_BASE_PATH=aura`
- **THEN** it refuses to start and names `PUBLIC_BASE_PATH`

#### Scenario: Trailing slash
- **WHEN** Event Service starts with `PUBLIC_BASE_PATH=/aura/`
- **THEN** it refuses to start and names `PUBLIC_BASE_PATH`

#### Scenario: Empty value
- **WHEN** Event Service starts with `PUBLIC_BASE_PATH` set to an empty string
- **THEN** it refuses to start and names `PUBLIC_BASE_PATH`

#### Scenario: Characters outside a path
- **WHEN** Event Service starts with `PUBLIC_BASE_PATH=/aura?x=1`
- **THEN** it refuses to start and names `PUBLIC_BASE_PATH`
