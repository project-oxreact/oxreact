# Oxreact patches to crash-handler 0.8.1

The Linux signal trampoline tries the registration mutex once. If setup, ptracer configuration or detach owns it, it uses the existing default-disposition and redelivery path. In particular it does not enter the previous-handler restoration mutex while installation holds both locks. The existing OS calls and alternate stack implementation are unchanged.
