(use-modules (gnu services shepherd) (gnu services)
             (gnu packages pulseaudio)
             (guix packages) (guix build-system trivial) (guix gexp))

;; Declare an independently verified static release in the operating system.
;; Only the executable belongs in the store. Keep policy and logs private.
(define (s2-package binary version)
  (package
    (name "s2")
    (version version)
    (source #f)
    (build-system trivial-build-system)
    (arguments
     (list #:builder
           #~(begin
               (mkdir #$output)
               (mkdir (string-append #$output "/bin"))
               (copy-file #$binary (string-append #$output "/bin/s2"))
               (chmod (string-append #$output "/bin/s2") #o555))))
    (synopsis "Semantic Substrate host inventory and diagnostics")
    (description "Query operating system resources and expose a policy-scoped service.")
    (home-page "https://github.com/sylin-org/s2")
    (license #f)))

(define* (s2-service package #:key (posture "local_only") (bind "127.0.0.1:7722"))
  (simple-service
   's2 shepherd-root-service-type
   (list
    (shepherd-service
     (documentation "Run the read-only S² server with optional Koi discovery.")
     (provision '(s2))
     (requirement '(user-processes loopback))
     (respawn? #t)
     (start #~(make-forkexec-constructor
               (list #$(file-append package "/bin/s2") "serve"
                     "--bind" #$bind "--read-only" "--posture" #$posture
                     "--log-dir" "/var/log/s2")
               #:file-creation-mask #o077
               #:environment-variables
               (list "HOME=/root"
                 "S2_STARTUP_SCOPE=machine"
                 (string-append "PATH=/run/current-system/profile/bin:/run/current-system/profile/sbin:"
                                #$(file-append pulseaudio "/bin"))
                 "SSL_CERT_FILE=/etc/ssl/certs/ca-certificates.crt")
               #:log-file "/var/log/s2.log"))
     (stop #~(make-kill-destructor))))))
