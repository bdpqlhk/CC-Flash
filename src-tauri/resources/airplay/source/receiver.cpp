// SPDX-License-Identifier: GPL-3.0-or-later
// Arcflow headless adapter for UxPlay 1.73.6. This executable and its complete
// corresponding source are distributed separately from the connector core.
// No GStreamer, decoding, playback, recording or input injection is included.
#include "raop.h"
#include "dnssd.h"
#include "admission.hpp"
#include <atomic>
#include <chrono>
#include <csignal>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <mutex>
#include <string>
#include <thread>
#include <vector>
#include <unistd.h>
#include <fcntl.h>
#include <cerrno>
#include <arpa/inet.h>
#include <libkern/OSByteOrder.h>

static volatile sig_atomic_t running = 1;
static std::atomic<bool> stop_requested{false};
static std::atomic<bool> received_video{false};
static std::atomic<bool> quiescing{false};
static_assert(std::atomic<bool>::is_always_lock_free);
static std::mutex frame_mutex;
static std::vector<unsigned char> parameters;
static std::string admitted_device;
static std::chrono::steady_clock::time_point admitted_at;
static void stop(int) { running = 0; }
// Ordered private pipe commands cannot be reordered/coalesced like signals.
static bool update_admission() {
    char commands[128];
    for (;;) {
        const ssize_t count=read(STDIN_FILENO,commands,sizeof(commands));
        if(count==0) return false;
        if(count<0) {if(errno==EINTR)continue;return errno==EAGAIN || errno==EWOULDBLOCK;}
        for(ssize_t i=0;i<count;++i) {
            if(commands[i]!='Q' && commands[i]!='R')return false;
            quiescing.store(commands[i]=='Q',std::memory_order_release);
        }
    }
}
static void noop(void*) {}
static void reset(void*,int) {}
static void vreset(void*,reset_type_t) {}
static void teardown(void*,bool*,bool*) {}
static void audio(void*,raop_ntp_t*,audio_decode_struct*) {}
static double volume(void*) { return -144.0; }
static void setvolume(void*,float) {}
static void metadata(void*,const void*,int) {}
static void remote(void*,const char*,const char*) {}
static void progress(void*,uint32_t*,uint32_t*,uint32_t*) {}
static void format(void*,unsigned char*,unsigned short*,bool*,bool*,uint64_t*) {}
static void size(void*,float*,float*,float*,float*) {}
static void mirror(void*,bool active) { if(!active && received_video.load()) stop_requested=true; }
static void pin(void*,char* value) {
    // Some managed iPhones mandate PIN authentication even for an open receiver.
    // This control message is consumed by the connector, never ordinary logs.
    if(!value || strlen(value)!=4) return;
    for(int i=0;i<4;i++) if(value[i]<'0'||value[i]>'9') return;
    std::fprintf(stderr,"ARCFLOW_AIRPLAY_PIN:%s\n",value);std::fflush(stderr);
}
static void registered(void*,const char*,const char*,const char*) {}
static bool check(void*,const char*) { return false; }
static const char* password(void*,int* len) { *len=0; return nullptr; }
static int codec(void*,video_codec_t c) { return c==VIDEO_CODEC_H264 ? 0:-1; }
static void request(void*,char* id,char*,char*,bool* admit) {
    std::lock_guard<std::mutex> lock(frame_mutex);
    const bool first=admitted_device.empty();
    *admit=admit_source(admitted_device,id,quiescing.load(std::memory_order_acquire));
    if (*admit && first) {
        admitted_at=std::chrono::steady_clock::now();
        std::fprintf(stderr,"ARCFLOW_AIRPLAY_ADMITTED\n");std::fflush(stderr);
    }
}
static void play(void*,const char*,float) {}
static void value(void*,float) {}
static float remove_playlist(void*) { return 0; }
static void info(void*,playback_info_t* p) { std::memset(p,0,sizeof(*p)); }
static void log_message(void*,int level,const char* message) {
    if(level<=3) std::fprintf(stderr,"AirPlay: %.500s\n",message);
}
static void video(void*,raop_ntp_t*,video_decode_struct* frame) {
    if(frame->is_h265 || frame->data_len<=0 || frame->data_len>16*1024*1024) return;
    received_video=true;
    std::lock_guard<std::mutex> lock(frame_mutex);
    std::vector<size_t> starts;
    for(size_t i=0;i+4<static_cast<size_t>(frame->data_len);++i)
        if(frame->data[i]==0 && frame->data[i+1]==0 && frame->data[i+2]==0 && frame->data[i+3]==1) starts.push_back(i);
    if(starts.empty()) return;
    bool key=false, new_sps=false;
    for(size_t i=0;i<starts.size();++i){
        size_t at=starts[i],end=i+1<starts.size()?starts[i+1]:frame->data_len;
        unsigned char type=frame->data[at+4]&31;
        if(type==5) key=true;
        if((type==7||type==8) && end-at<4096){
            if(type==7){parameters.clear();new_sps=true;}
            if(parameters.size()<8192) parameters.insert(parameters.end(),frame->data+at,frame->data+end);
        }
    }
    size_t extra=key && !new_sps ? parameters.size():0;
    uint32_t length=htonl(static_cast<uint32_t>(frame->data_len+extra));
    auto micros=std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now().time_since_epoch()).count();
    uint64_t pts=OSSwapHostToBigInt64(static_cast<uint64_t>(micros));
    if(fwrite(&length,4,1,stdout)!=1 || fwrite(&pts,8,1,stdout)!=1) {stop_requested=true;return;}
    if(extra) fwrite(parameters.data(),1,extra,stdout);
    if(fwrite(frame->data,1,frame->data_len,stdout)!=static_cast<size_t>(frame->data_len)) stop_requested=true;
    fflush(stdout);
}
int main(int argc,char** argv){
    if(argc!=3 && !(argc==4 && std::strcmp(argv[3],"--persistent")==0)){std::fprintf(stderr,"Usage: arcflow-airplay NAME IDENTITY [--persistent]\n");return 2;}
    const bool persistent=argc==4;
    const std::string name=argv[1],identity=argv[2];
    if(name.empty()||name.size()>120||identity.size()!=17)return 2;
    signal(SIGINT,stop);signal(SIGTERM,stop);signal(SIGPIPE,stop);
    if(fcntl(STDIN_FILENO,F_SETFL,fcntl(STDIN_FILENO,F_GETFL)|O_NONBLOCK)<0)return 2;
    raop_callbacks_t cb{};
    cb.audio_process=audio;cb.video_process=video;cb.video_pause=noop;cb.video_resume=noop;
    cb.conn_feedback=noop;cb.conn_reset=reset;cb.video_reset=vreset;
    cb.conn_init=noop;cb.conn_destroy=noop;cb.conn_teardown=teardown;
    cb.audio_flush=noop;cb.video_flush=noop;cb.audio_set_client_volume=volume;
    cb.audio_set_volume=setvolume;cb.audio_set_metadata=metadata;cb.audio_set_coverart=metadata;
    cb.audio_stop_coverart_rendering=noop;cb.audio_remote_control_id=remote;
    cb.audio_set_progress=progress;cb.audio_get_format=format;cb.video_report_size=size;
    cb.mirror_video_running=mirror;cb.report_client_request=request;cb.display_pin=pin;
    cb.register_client=registered;cb.check_register=check;cb.passwd=password;cb.export_dacp=remote;
    cb.video_set_codec=codec;cb.on_video_play=play;cb.on_video_scrub=value;cb.on_video_rate=value;
    cb.on_video_stop=noop;cb.on_video_acquire_playback_info=info;cb.on_video_playlist_remove=remove_playlist;
    raop_t* server=raop_init(&cb);if(!server)return 1;
    raop_set_log_callback(server,log_message,nullptr);raop_set_log_level(server,3);
    // Ephemeral session identity: no receiver private key or phone pairing data
    // is written to disk. Do not set the "pin" property: even pin=0 enables
    // mandatory PIN authentication in UxPlay. Protocol encryption remains on.
    if(raop_init2(server,0,identity.c_str(),"")){raop_destroy(server);return 1;}
    raop_set_plist(server,"width",1920);raop_set_plist(server,"height",1080);
    raop_set_plist(server,"maxFPS",30);
    int error=0;char hw[6];unsigned int n[6];
    if(sscanf(identity.c_str(),"%x:%x:%x:%x:%x:%x",&n[0],&n[1],&n[2],&n[3],&n[4],&n[5])!=6)return 2;
    for(int i=0;i<6;i++)hw[i]=static_cast<char>(n[i]);
    dnssd_t* dns=dnssd_init(name.c_str(),name.size(),hw,6,&error,0);
    if(!dns||error){raop_destroy(server);return 1;}
    dnssd_set_airplay_features(dns,0,0);dnssd_set_airplay_features(dns,4,0);
    dnssd_set_airplay_features(dns,7,1);dnssd_set_airplay_features(dns,42,0);
    raop_set_dnssd(server,dns);
    unsigned short port=0;
    if(raop_start_httpd(server,&port)<0){raop_destroy(server);dnssd_destroy(dns);return 1;}
    raop_set_port(server,port);
    if(dnssd_register_raop(dns,port)||dnssd_register_airplay(dns,port)){dnssd_destroy(dns);raop_destroy(server);return 1;}
    std::fprintf(stderr,"AirPlay receiver ready; choose Arcflow in Screen Mirroring.\n");
    const auto deadline=std::chrono::steady_clock::now()+std::chrono::seconds(60);
    bool timed_out=false;
    const pid_t parent=getppid();
    while(running && !stop_requested.load()){
        // Close persistent reception even if the supervising app/core crashes.
        if(getppid()!=parent || !update_admission()) break;
        {
            std::lock_guard<std::mutex> lock(frame_mutex);
            // Admission and this idle check share the same lock. Quiescence
            // never interrupts an admitted source, including its first frame.
            if(quiescing.load(std::memory_order_acquire) && admitted_device.empty()) break;
            if(!received_video.load() && !admitted_device.empty()
               && std::chrono::steady_clock::now()-admitted_at>=std::chrono::seconds(60)) {timed_out=true;break;}
        }
        if(!persistent && !received_video.load() && std::chrono::steady_clock::now()>=deadline){timed_out=true;break;}
        std::this_thread::sleep_for(std::chrono::milliseconds(100));
    }
    dnssd_unregister_airplay(dns);dnssd_unregister_raop(dns);raop_stop_httpd(server);raop_destroy(server);dnssd_destroy(dns);
    return timed_out ? 75 : 0;
}
