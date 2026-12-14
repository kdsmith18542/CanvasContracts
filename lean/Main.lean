import Lean.Data.Json
import CanvasCore.Differential
import CanvasCore.Checker

open Lean CanvasCore.Differential

/-- Runs the per-build checker on canonical CoreIR CBOR and prints a JSON report. -/
def runCheck (path : String) : IO UInt32 := do
  let bytes ← IO.FS.readBinFile path
  let result := CanvasCore.Checker.checkCoreCbor bytes.data
  IO.println (CanvasCore.Checker.checkReportJson result).compress
  match result with
  | .ok violations => return if violations.isEmpty then 0 else 1
  | .error _ => return 1

/-- Runs a differential scenario JSON file and prints the outcome JSON. -/
def runScenarioFile (path : String) : IO UInt32 := do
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

def main (args : List String) : IO UInt32 := do
  match args with
  | ["check", path] => runCheck path
  | [path] => runScenarioFile path
  | _ =>
      IO.eprintln "usage: core_cli <scenario.json> | core_cli check <core.cbor>"
      return 1
