# claude/no-changes-everywhere

## Added

- `delivery::View`, `VersionTag::of_view` and `VersionTag::or_read`: a read that nothing changed costs one small
  version query. HQ item `B-261225-shared-web-delivery-layer`.
- `delivery::assert_no_changes_is_304` for the tests of a service.

## Tests

`tests/delivery.rs`: every part of a view changes the tag, an unchanged view is not built again, a write during the
read is not hidden, and the assertion finds a missed write and a shared tag.
