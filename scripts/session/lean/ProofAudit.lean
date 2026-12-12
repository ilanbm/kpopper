import Main

#print axioms EpistemicCore.accepted_view_preserves_conflict_signal
#print axioms EpistemicCore.accepted_view_accounts_for_every_link
#print axioms EpistemicCore.scan_accounts_for_every_row
#print axioms EpistemicCore.changed_does_not_falsify
#print axioms EpistemicCore.unknown_is_not_a_negative_result

-- Ordinary reference detection deliberately accepts a literal substring,
-- including inside prose or another identifier. Exercise both index paths.
#guard Id.run do
  let ids := ["x.y", "x.y.more", "end.", "a..b", ".😀", "ע.ב", "noDot",
      "z.é", "z.é", "p.abc", "p.abc.more"] ++
    ((List.range 64).map (fun i => "key" ++ toString i ++ ".abc.tail"))
  let texts := ["", "noDot", ".abc.fail", "P.ABC", "z.E", "word.end", "a...b"] ++
    ids ++ ids.map (fun id => "prefix/" ++ id ++ "extra")
  return [ids, ids.reverse, (ids.drop 17 ++ ids.take 17)].all fun order =>
    let record := Lean.Json.mkObj [("nodes", Lean.Json.mkObj (order.map (fun id => (id, Lean.Json.null))))]
    let indexed := EpistemicCore.indexRecord record
    texts.all fun text =>
      EpistemicCore.refersToRecord indexed text == ids.any (fun id => id.contains '.' && (text.splitOn id).length > 1)
