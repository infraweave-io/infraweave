# Defs

This package contains all the shared definitions, it's pretty much only structs that are common to multiple packages.

## Struct/Schema evolution
De-serialization is linient in the sense that additional fields are ignored, you can add fields and an earlier version of the struct can still de-serialize the json into a struct.
Other way around needs special care, old data new struct. So you need to tend to how new fields are added to the struct. Both for de-serialization but also for the consumer of the struct.

### ModuleResp
Always add new fields as Option<_> since this will indicated for the consumer that a field hasn't been set instead if receiveing a default value for the datatype and not knowing if it's intentional, this also drives defensive coding, since it's Option<_> we can not expect a value.

ModuleResp is also included in the schema_test, so there is a unittest that test de-serialization and checks that serialization of the current exists as the latest generation of ModuleResp.

The test is `src/schema_test.rs#schema_evolution_module_resp` if the current generation is missing it can be created and commited to code using the ignored test `src/schema_test.rs#write_new_default_module_resp_json`

Adding field the correct way, will prevent the creation of a new generation. But as mentioned, care needs to be taken in the consuming code.
