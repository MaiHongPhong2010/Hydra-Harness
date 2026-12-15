(component
  (core module $module
    (memory (export "memory") 1)
    (global $heap (mut i32) (i32.const 128))
    (func (export "realloc") (param i32 i32 i32) (param $size i32) (result i32)
      (local $start i32)
      global.get $heap
      local.tee $start
      local.get $size
      i32.add
      global.set $heap
      local.get $start)
    (func (export "invoke") (param i32 i32) (param $input i32) (param $length i32) (result i32)
      i32.const 0
      i32.const 0
      i32.store
      i32.const 4
      local.get $input
      i32.store
      i32.const 8
      local.get $length
      i32.store
      i32.const 0))
  (core instance $instance (instantiate $module))
  (alias core export $instance "memory" (core memory $memory))
  (alias core export $instance "realloc" (core func $realloc))
  (alias core export $instance "invoke" (core func $invoke))
  (func (export "invoke") (param "tool" string) (param "input" string) (result (result string (error string)))
    (canon lift (core func $invoke) (memory $memory) (realloc $realloc))))
