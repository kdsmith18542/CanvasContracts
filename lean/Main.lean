import Lean.Data.Json
import CanvasCore.Differential

open Lean CanvasCore.Differential

/-- Runs a differential scenario JSON file and prints the outcome JSON. -/
def main (args : List String) : IO UInt32 := do
  match args with
  | [path] => do
      let input ← IO.FS.readFile path
      match Json.parse input with
      | .error err =>
          IO.eprintln s!"invalid scenario JSON: {err}"
          return 1
      | .ok json =>
          match decodeScenario json with
          | .error err =>
              IO.eprintln s!"invalid scenario: {err}"
              return 1
          | .ok scenario =>
              match runScenario scenario with
              | .error err =>
                  IO.eprintln s!"scenario failed: {err}"
                  return 1
              | .ok outcome =>
                  IO.println (outcomeToJson outcome).compress
                  return 0
  | _ =>
      IO.eprintln "usage: core_cli <scenario.json>"
      return 1
