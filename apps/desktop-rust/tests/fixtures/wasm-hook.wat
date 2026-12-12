(component
  (core module $module
    (memory (export "memory") 1)
    (data (i32.const 16) "fixture denies task changes")
    (global $heap (mut i32) (i32.const 128))
    (func (export "realloc") (param i32 i32 i32) (param $size i32) (result i32)
      (local $start i32)
      global.get $heap
      local.tee $start
      local.get $size
      i32.add
      global.set $heap
      local.get $start)
    (func (export "before-tool") (param i32 i32 i32 i32) (param $input i32) (param $length i32) (result i32)
      (local $index i32)
      (block $checked
        (loop $read
          local.get $index
          local.get $length
          i32.ge_u
          br_if $checked
          local.get $input
          local.get $index
          i32.add
          i32.load8_u
          i32.const 64
          i32.eq
          (if
            (then
              i32.const 4
              i32.const 1
              i32.store8
              i32.const 8
              i32.const 16
              i32.store
              i32.const 12
              i32.const 27
              i32.store
              br $checked))
          local.get $index
          i32.const 1
          i32.add
          local.set $index
          br $read))
      i32.const 0))
  (core instance $instance (instantiate $module))
  (alias core export $instance "memory" (core memory $memory))
  (alias core export $instance "realloc" (core func $realloc))
  (alias core export $instance "before-tool" (core func $before))
  (func (export "before-tool") (param "hook" string) (param "tool" string) (param "input" string)
    (result (result (option string) (error string)))
    (canon lift (core func $before) (memory $memory) (realloc $realloc))))
