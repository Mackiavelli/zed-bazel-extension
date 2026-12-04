; Targets: java_library(name = "foo") → "java_library foo"
(module
  (expression_statement
    (call
      function: (_) @context
      arguments: (argument_list
        (keyword_argument
          name: (identifier) @_name_kw
          value: (string (string_content) @name))))
    (#eq? @_name_kw "name")) @item)

; .bzl: function / macro definitions
(function_definition
  "def" @context
  name: (identifier) @name) @item

; Top-level constants
(module
  (expression_statement
    (assignment
      left: (identifier) @name) @item))
