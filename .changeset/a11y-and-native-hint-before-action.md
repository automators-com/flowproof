- **A click that navigates or submits still records what it clicked.** The
  fingerprint read was already moved to before the action (#914, #910), but
  the a11y hint and the native id were still read only after — both failed
  for the exact clicks that most need a type to export, and
  `<button>Login</button>` on the-internet.herokuapp.com was carrying no
  a11y, no native id and no fingerprint on the one navigating step. The
  reads move to before the action too, with the post-action read kept as a
  fallback for the case the target only appeared while the action waited
  for it. Exporters that key off the recorded element kind (role=button /
  fingerprint.kind=button → Tosca's Button scope) now work automatically
  for a form-submit login click. (#910)
